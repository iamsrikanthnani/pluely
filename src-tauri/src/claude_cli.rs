//! "Brain" provider that drives the user's own `claude` CLI (Claude Code) in headless mode,
//! so answers use their logged-in Claude subscription. We never read or store its credentials:
//! the CLI authenticates itself (macOS Keychain / ~/.claude).

use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

static CANCEL: Lazy<Mutex<Option<oneshot::Sender<()>>>> = Lazy::new(|| Mutex::new(None));

#[derive(Deserialize)]
pub struct HistoryMsg {
    pub role: String,
    pub content: String,
}

/// Find the `claude` binary. GUI apps do not inherit the shell PATH, so look in the usual
/// install locations and then ask a login shell.
async fn resolve_claude(explicit: Option<String>) -> Result<PathBuf, String> {
    if let Some(p) = explicit.filter(|p| !p.trim().is_empty()) {
        let pb = PathBuf::from(p.trim());
        return if pb.exists() { Ok(pb) } else { Err(format!("Claude CLI not found at {}", p.trim())) };
    }
    let home = std::env::var("HOME").unwrap_or_default();
    for c in [
        format!("{home}/.claude/local/claude"),
        format!("{home}/.local/bin/claude"),
        "/opt/homebrew/bin/claude".to_string(),
        "/usr/local/bin/claude".to_string(),
    ] {
        if std::path::Path::new(&c).exists() {
            return Ok(PathBuf::from(c));
        }
    }
    #[cfg(unix)]
    {
        let out = Command::new("/bin/sh")
            .args(["-lc", "command -v claude"])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !p.is_empty() {
            return Ok(PathBuf::from(p));
        }
    }
    #[cfg(windows)]
    {
        let out = Command::new("where").arg("claude").output().await.map_err(|e| e.to_string())?;
        let p = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string();
        if out.status.success() && !p.is_empty() {
            return Ok(PathBuf::from(p));
        }
    }
    Err("Claude CLI not found. Install Claude Code and run `claude` once to log in, or set the CLI path.".to_string())
}

fn build_prompt(history: &[HistoryMsg], user_message: &str, image_paths: &[PathBuf]) -> String {
    let mut p = String::new();
    if !history.is_empty() {
        p.push_str("Conversation so far:\n");
        for m in history {
            let who = if m.role == "assistant" { "Assistant" } else { "User" };
            p.push_str(&format!("{who}: {}\n", m.content));
        }
        p.push_str("\nContinue the conversation. Reply only to the latest user message.\n\n");
    }
    p.push_str(user_message);
    if !image_paths.is_empty() {
        p.push_str("\n\nScreenshots attached as image files (use the Read tool to view them):\n");
        for i in image_paths {
            p.push_str(&format!("- {}\n", i.display()));
        }
    }
    p
}

struct RunOutcome {
    streamed_any: bool,
    final_text: Option<String>,
    error: Option<String>,
    stderr: String,
    status_ok: bool,
}

async fn run_once(
    app: &AppHandle,
    bin: &PathBuf,
    args: &[String],
    prompt: &str,
    cancel_rx: &mut oneshot::Receiver<()>,
) -> Result<RunOutcome, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        // An API key in the environment would silently bill the API instead of the subscription.
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("CLAUDE_CODE_USE_BEDROCK")
        .env_remove("CLAUDE_CODE_USE_VERTEX")
        .env_remove("CLAUDE_CODE_USE_FOUNDRY");
    let mut child = cmd.spawn().map_err(|e| format!("Failed to start Claude CLI: {e}"))?;

    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let prompt = prompt.to_string();
    tokio::spawn(async move {
        let _ = stdin.write_all(prompt.as_bytes()).await;
        let _ = stdin.shutdown().await;
    });

    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let stderr_task = tokio::spawn(async move {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s).await;
        s
    });

    let mut lines = BufReader::new(stdout).lines();
    let mut out = RunOutcome { streamed_any: false, final_text: None, error: None, stderr: String::new(), status_ok: false };
    loop {
        tokio::select! {
            _ = &mut *cancel_rx => {
                let _ = child.kill().await;
                out.error = Some("cancelled".into());
                break;
            }
            line = lines.next_line() => {
                let Some(line) = line.map_err(|e| e.to_string())? else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v.get("type").and_then(|t| t.as_str()) {
                    Some("stream_event") => {
                        let d = &v["event"]["delta"];
                        if d["type"] == "text_delta" {
                            if let Some(t) = d["text"].as_str() {
                                out.streamed_any = true;
                                let _ = app.emit("claude_cli_chunk", t.to_string());
                            }
                        }
                    }
                    Some("result") => {
                        if v["is_error"].as_bool().unwrap_or(false) || v["subtype"].as_str().map(|s| s != "success").unwrap_or(false) {
                            let msg = v["result"].as_str().map(|s| s.to_string())
                                .or_else(|| v["errors"].as_array().map(|a| a.iter().filter_map(|e| e.as_str()).collect::<Vec<_>>().join("; ")))
                                .unwrap_or_else(|| "Claude CLI reported an error".into());
                            out.error = Some(msg);
                        } else {
                            out.final_text = v["result"].as_str().map(|s| s.to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    out.status_ok = status.success();
    out.stderr = stderr_task.await.unwrap_or_default();
    Ok(out)
}

/// Stream a completion from the Claude CLI. Emits `claude_cli_chunk` (text) and finally
/// `claude_cli_complete`. Returns Err with a readable message when it cannot run.
#[tauri::command]
pub async fn claude_cli_stream(
    app: AppHandle,
    user_message: String,
    system_prompt: Option<String>,
    history: Option<Vec<HistoryMsg>>,
    images_base64: Option<Vec<String>>,
    model: Option<String>,
    claude_path: Option<String>,
) -> Result<(), String> {
    let bin = resolve_claude(claude_path).await?;

    // Screenshots are handed over as temp files that the CLI may Read (nothing else is allowed).
    let mut image_paths: Vec<PathBuf> = Vec::new();
    let mut tmp_dir: Option<PathBuf> = None;
    if let Some(images) = images_base64.filter(|i| !i.is_empty()) {
        let dir = std::env::temp_dir().join(format!("pluely-claude-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for (i, img) in images.iter().enumerate() {
            let b64 = img.split_once(',').map(|(_, r)| r).unwrap_or(img);
            let bytes = general_purpose::STANDARD.decode(b64.trim()).map_err(|e| e.to_string())?;
            let ext = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) { "png" } else { "jpg" };
            let p = dir.join(format!("screenshot-{i}.{ext}"));
            std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
            image_paths.push(p);
        }
        tmp_dir = Some(dir);
    }

    let prompt = build_prompt(history.as_deref().unwrap_or(&[]), &user_message, &image_paths);

    let mut base_args: Vec<String> = vec![
        "-p".into(),
        "--output-format".into(), "stream-json".into(),
        "--verbose".into(),
        "--include-partial-messages".into(),
        "--no-session-persistence".into(),
        "--model".into(), model.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| "sonnet".into()),
    ];
    if let Some(sp) = system_prompt.filter(|s| !s.trim().is_empty()) {
        base_args.push("--system-prompt".into());
        base_args.push(sp);
    }
    if let Some(dir) = &tmp_dir {
        base_args.extend(["--tools".into(), "Read".into(), "--allowedTools".into(), "Read".into(), "--add-dir".into(), dir.to_string_lossy().to_string()]);
    } else {
        base_args.extend(["--tools".into(), "".into()]); // plain assistant: no tools at all
    }

    let (tx, mut rx) = oneshot::channel::<()>();
    *CANCEL.lock().map_err(|_| "poisoned".to_string())? = Some(tx);

    // `--safe-mode` keeps CLAUDE.md / hooks / MCP out of the way; fall back if this CLI predates it.
    let mut args = base_args.clone();
    args.push("--safe-mode".into());
    let mut outcome = run_once(&app, &bin, &args, &prompt, &mut rx).await;
    if let Ok(o) = &outcome {
        if !o.status_ok && !o.streamed_any && o.stderr.to_lowercase().contains("safe-mode") {
            outcome = run_once(&app, &bin, &base_args, &prompt, &mut rx).await;
        }
    }

    if let Some(d) = tmp_dir {
        let _ = std::fs::remove_dir_all(d);
    }
    *CANCEL.lock().map_err(|_| "poisoned".to_string())? = None;

    let o = outcome?;
    if o.error.as_deref() == Some("cancelled") {
        let _ = app.emit("claude_cli_complete", ());
        return Ok(());
    }
    if let Some(e) = o.error {
        let _ = app.emit("claude_cli_complete", ());
        return Err(e);
    }
    if !o.streamed_any {
        match o.final_text {
            Some(t) if !t.is_empty() => {
                let _ = app.emit("claude_cli_chunk", t);
            }
            _ if !o.status_ok => {
                let _ = app.emit("claude_cli_complete", ());
                let hint = o.stderr.trim();
                return Err(if hint.is_empty() {
                    "Claude CLI exited with an error. Is it logged in? Run `claude` in a terminal once.".to_string()
                } else {
                    format!("Claude CLI error: {hint}")
                });
            }
            _ => {}
        }
    }
    let _ = app.emit("claude_cli_complete", ());
    Ok(())
}

#[tauri::command]
pub fn claude_cli_cancel() {
    if let Ok(mut g) = CANCEL.lock() {
        if let Some(tx) = g.take() {
            let _ = tx.send(());
        }
    }
}

/// Quick check for the settings UI: where is the CLI and what version is it?
#[tauri::command]
pub async fn claude_cli_check(claude_path: Option<String>) -> Result<String, String> {
    let bin = resolve_claude(claude_path).await?;
    let out = Command::new(&bin).arg("--version").output().await.map_err(|e| e.to_string())?;
    Ok(format!("{} ({})", String::from_utf8_lossy(&out.stdout).trim(), bin.display()))
}
