//! Drives the user's own coding-agent CLIs as the "brain" (LLM), using their logged-in
//! subscriptions. We never read or store credentials: the CLIs authenticate themselves.
//!
//! * Claude Code (`claude`): ONE long-lived process (stream-json in/out). Spawning per message costs
//!   2-30 s; a warm process answers in ~1 s. Pre-warm with `cli_agent_warm`.
//! * Qoder (`qodercli`): one process per message (its stream-json input schema is undocumented), with
//!   defensive output parsing. Untested against a real install.
//!
//! Events (all carry `request_id` so concurrent/cancelled requests never mix):
//! `cli_agent_chunk` {agent,request_id,text}, `cli_agent_complete` {agent,request_id}, `cli_agent_metrics`.

use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};

#[derive(Deserialize, Clone)]
pub struct HistoryMsg {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Agent {
    Claude,
    Qoder,
}

impl Agent {
    fn parse(s: &str) -> Result<Agent, String> {
        match s {
            "claude" => Ok(Agent::Claude),
            "qoder" => Ok(Agent::Qoder),
            o => Err(format!("Unknown agent: {o}")),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Qoder => "qoder",
        }
    }
}

#[derive(Serialize, Clone)]
struct Metrics {
    agent: &'static str,
    model: String,
    /// true when an already-running process answered (no startup cost)
    reused: bool,
    /// time spent starting a new process before the message could be sent (0 when reused)
    spawn_ms: u64,
    /// message sent -> first text
    ttft_ms: Option<u64>,
    total_ms: u64,
    chars: usize,
}

// ---------- binary discovery ----------

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

async fn login_shell_which(name: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        let out = Command::new("/bin/sh")
            .args(["-lc", &format!("command -v {name}")])
            .output()
            .await
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && p.starts_with('/') {
            return Some(PathBuf::from(p));
        }
    }
    #[cfg(windows)]
    {
        let out = Command::new("where").arg(name).output().await.ok()?;
        let p = String::from_utf8_lossy(&out.stdout).lines().next()?.trim().to_string();
        if out.status.success() && !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let _ = name;
    None
}

/// The `qoder` name may be Qoder's IDE launcher rather than the CLI, so confirm it supports `--print`.
async fn is_qoder_cli(path: &Path) -> bool {
    let fut = Command::new(path).arg("--help").output();
    match tokio::time::timeout(Duration::from_secs(8), fut).await {
        Ok(Ok(o)) => {
            let t = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            t.contains("--print") || t.contains("stream-json")
        }
        _ => false,
    }
}

async fn resolve_bin(agent: Agent, explicit: Option<String>) -> Result<PathBuf, String> {
    if let Some(p) = explicit.filter(|p| !p.trim().is_empty()) {
        let pb = PathBuf::from(p.trim());
        return if pb.is_file() { Ok(pb) } else { Err(format!("CLI not found at {}", p.trim())) };
    }
    let h = home();
    let (names, dirs): (&[&str], Vec<String>) = match agent {
        Agent::Claude => (
            &["claude"],
            vec![format!("{h}/.claude/local"), format!("{h}/.local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()],
        ),
        Agent::Qoder => (
            &["qodercli", "qoder"],
            vec![format!("{h}/.qoder/bin"), format!("{h}/.local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()],
        ),
    };
    for name in names {
        for d in &dirs {
            let p = PathBuf::from(d).join(name);
            if p.is_file() && (agent != Agent::Qoder || *name == "qodercli" || is_qoder_cli(&p).await) {
                return Ok(p);
            }
        }
        if let Some(p) = login_shell_which(name).await {
            if agent != Agent::Qoder || *name == "qodercli" || is_qoder_cli(&p).await {
                return Ok(p);
            }
        }
    }
    Err(match agent {
        Agent::Claude => "Claude CLI not found. Install Claude Code (brew install --cask claude-code) and run `claude` once to log in.".into(),
        Agent::Qoder => "Qoder CLI not found. Install it (curl -fsSL https://qoder.com/install | bash) and log in with `qodercli`.".into(),
    })
}

fn clean_env(cmd: &mut Command) {
    // An API key in the environment would silently bill the API instead of the subscription.
    for k in [
        "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        cmd.env_remove(k);
    }
}

// ---------- prompt building ----------

fn build_context(history: &[HistoryMsg]) -> String {
    let mut p = String::from("Conversation so far:\n");
    for m in history {
        let who = if m.role == "assistant" { "Assistant" } else { "User" };
        p.push_str(&format!("{who}: {}\n", m.content));
    }
    p
}

fn save_images(dir: &Path, images: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for (i, img) in images.iter().enumerate() {
        let b64 = img.split_once(',').map(|(_, r)| r).unwrap_or(img);
        let bytes = general_purpose::STANDARD.decode(b64.trim()).map_err(|e| e.to_string())?;
        let ext = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) { "png" } else { "jpg" };
        let p = dir.join(format!("screenshot-{}-{i}.{ext}", uuid::Uuid::new_v4().simple()));
        std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        out.push(p);
    }
    Ok(out)
}

fn with_images(mut text: String, paths: &[PathBuf]) -> String {
    if !paths.is_empty() {
        text.push_str("\n\nScreenshots attached as image files (use the Read tool to view them):\n");
        for p in paths {
            text.push_str(&format!("- {}\n", p.display()));
        }
    }
    text
}

// ---------- Claude: persistent process ----------

struct Live {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::UnboundedReceiver<String>,
    stderr: Arc<StdMutex<String>>,
    model: String,
    system_prompt: String,
    /// what this process has seen: (role, text), chronological
    transcript: Vec<(String, String)>,
    dir: PathBuf,
    spawned: Instant,
    last_used: Instant,
    bin: PathBuf,
    /// the process may hold context we could not clear (Qoder): replace it after this reply
    needs_reset: bool,
}

/// The CLI only ever sees the last N exchanges (user + assistant), matching the frontend's
/// MAX_CONTEXT_EXCHANGES. Keeps prompts small, so replies stay fast however long a call runs.
const HISTORY_WINDOW: usize = 5;

// Three warm processes at most: Claude (text, no tools = fastest), Qoder (text), and Claude with the
// Read tool, started lazily the first time a screenshot is sent.
type Slot = Arc<Mutex<Option<Live>>>;
static SLOTS: Lazy<[Slot; 3]> = Lazy::new(|| {
    [Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None))]
});
fn slot(a: Agent, vision: bool) -> Slot {
    SLOTS[match (a, vision) {
        (Agent::Claude, false) => 0,
        (Agent::Qoder, _) => 1,
        (Agent::Claude, true) => 2,
    }]
    .clone()
}
fn label(a: Agent) -> &'static str {
    if a == Agent::Claude { "Claude" } else { "Qoder" }
}
static CANCELS: Lazy<StdMutex<HashMap<String, oneshot::Sender<()>>>> = Lazy::new(|| StdMutex::new(HashMap::new()));
const IDLE_KILL: Duration = Duration::from_secs(15 * 60);
const MAX_TURNS: usize = 60;

fn spawn_agent(agent: Agent, bin: &Path, model: &str, system_prompt: &str, safe_mode: bool, vision: bool) -> Result<Live, String> {
    let dir = std::env::temp_dir().join(format!("pluely-claude-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut args: Vec<String> = vec![
        "-p".into(), "--input-format".into(), "stream-json".into(), "--output-format".into(), "stream-json".into(),
        "--include-partial-messages".into(), "--no-session-persistence".into(),
    ];
    if agent == Agent::Claude && vision {
        // Read is available but NOT pre-approved: the CLI allows it only inside its working dir (our
        // screenshot folder) and denies anything else (verified), so screenshot content cannot make
        // it read your files.
        args.extend(["--verbose".into(), "--tools".into(), "Read".into()]);
    } else if agent == Agent::Claude {
        // Plain assistant, no tools: ~100 ms faster first word (fewer prompt tokens to process).
        args.extend(["--verbose".into(), "--tools".into(), "".into()]);
    } else {
        // Qoder: plain assistant, no tools at all (screenshot requests use the one-shot path).
        args.extend(["--tools".into(), "".into()]);
    }
    if !model.is_empty() {
        args.extend(["--model".into(), model.to_string()]);
    }
    if !system_prompt.trim().is_empty() {
        args.extend(["--system-prompt".into(), system_prompt.to_string()]);
    }
    if safe_mode {
        args.push("--safe-mode".into());
    }
    let mut cmd = Command::new(bin);
    cmd.args(&args)
        .current_dir(&dir) // the only place the Read tool can see by default
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    clean_env(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("Failed to start {} CLI: {e}", label(agent)))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;

    let (tx, rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let err_buf = Arc::new(StdMutex::new(String::new()));
    let eb = err_buf.clone();
    tokio::spawn(async move {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s).await;
        if let Ok(mut g) = eb.lock() {
            *g = s.chars().take(4000).collect();
        }
    });
    Ok(Live {
        child, stdin, rx, stderr: err_buf, model: model.to_string(), system_prompt: system_prompt.to_string(),
        transcript: Vec::new(), dir, spawned: Instant::now(), last_used: Instant::now(), bin: bin.to_path_buf(),
        needs_reset: false,
    })
}

/// Spawn, and if the Claude CLI predates `--safe-mode` fall back to running without it.
async fn start_agent(agent: Agent, bin: &Path, model: &str, system_prompt: &str, vision: bool) -> Result<Live, String> {
    let safe = agent == Agent::Claude;
    let mut live = spawn_agent(agent, bin, model, system_prompt, safe, vision)?;
    // A CLI that rejects an unknown flag exits almost immediately.
    tokio::time::sleep(Duration::from_millis(400)).await;
    if let Ok(Some(_)) = live.child.try_wait() {
        let msg = live.stderr.lock().map(|g| g.to_lowercase()).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&live.dir);
        if safe && (msg.contains("safe-mode") || msg.contains("unknown option")) {
            live = spawn_agent(agent, bin, model, system_prompt, false, vision)?;
        } else {
            let hint = msg.trim().chars().take(200).collect::<String>();
            return Err(format!("{} CLI exited at startup. Is it logged in? {}", label(agent), hint));
        }
    }
    // idle reaper: free the process when unused
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let sl = slot(agent, vision);
            let mut g = sl.lock().await;
            match g.as_mut() {
                None => break,
                Some(l) if l.last_used.elapsed() > IDLE_KILL => {
                    if let Some(l) = g.take() {
                        let _ = std::fs::remove_dir_all(&l.dir);
                    }
                    break;
                }
                _ => {}
            }
        }
    });
    Ok(live)
}

fn alive(l: &mut Live) -> bool {
    matches!(l.child.try_wait(), Ok(None))
}

/// Pre-start the CLI process so the first real message is fast. Safe to call repeatedly.
#[tauri::command]
pub async fn cli_agent_warm(agent: String, model: Option<String>, system_prompt: Option<String>, cli_path: Option<String>) -> Result<(), String> {
    let a = Agent::parse(&agent)?;
    let model = model.unwrap_or_default();
    let sp = system_prompt.unwrap_or_else(|| "You are a helpful assistant.".into());
    let s = slot(a, false);
    let mut g = s.lock().await;
    if let Some(l) = g.as_mut() {
        // Already warm with this model: nothing to do. A different system prompt does NOT restart the
        // process (a restart can cost 3-30 s); the first request applies it with a short note instead.
        if alive(l) && l.model == model {
            return Ok(());
        }
    }
    if let Some(old) = g.take() {
        let _ = std::fs::remove_dir_all(&old.dir);
    }
    let bin = resolve_bin(a, cli_path).await?;
    *g = Some(start_agent(a, &bin, &model, &sp, false).await?);
    Ok(())
}

#[tauri::command]
pub async fn cli_agent_stop(agent: String) -> Result<(), String> {
    let a = Agent::parse(&agent)?;
    for vision in [false, true] {
        let sl = slot(a, vision);
        let taken = sl.lock().await.take();
        if let Some(l) = taken {
            let _ = std::fs::remove_dir_all(&l.dir);
        }
    }
    Ok(())
}

/// Cancel one request (by id) or, with no id, every running request.
#[tauri::command]
pub fn cli_agent_cancel(request_id: Option<String>) {
    if let Ok(mut g) = CANCELS.lock() {
        match request_id {
            Some(id) => {
                if let Some(tx) = g.remove(&id) {
                    let _ = tx.send(());
                }
            }
            None => {
                for (_, tx) in g.drain() {
                    let _ = tx.send(());
                }
            }
        }
    }
}

fn emit_chunk(app: &AppHandle, agent: Agent, rid: &str, text: &str) {
    let _ = app.emit("cli_agent_chunk", serde_json::json!({ "agent": agent.name(), "request_id": rid, "text": text }));
}

/// Claude's `/clear` wipes the session's memory in ~0.4 s with no model call (verified).
/// (Qoder accepts `/clear` and `/new` but keeps its memory, also verified, so it is respawned instead.)
async fn clear_claude(live: &mut Live) -> bool {
    let msg = serde_json::json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":"/clear"}]}});
    if live.stdin.write_all(format!("{msg}\n").as_bytes()).await.is_err() || live.stdin.flush().await.is_err() {
        return false;
    }
    loop {
        match tokio::time::timeout(Duration::from_secs(10), live.rx.recv()).await {
            Ok(Some(line)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if v["type"] == "result" {
                        return true;
                    }
                }
            }
            _ => return false,
        }
    }
}

/// Messages the CLI process may hold before it is trimmed (10 exchanges); trimming rebuilds its
/// memory from the last HISTORY_WINDOW exchanges. Between trims it only ever appends, so replies stay
/// incremental (prompt-cached) instead of re-sending context every turn.
const TRIM_AT: usize = HISTORY_WINDOW * 4;

/// Feed `msgs` to a freshly cleared process as one "memorise this" turn and wait for it to finish.
async fn prime(live: &mut Live, msgs: &[(String, String)]) -> bool {
    let hist: Vec<HistoryMsg> = msgs.iter().map(|(r, c)| HistoryMsg { role: r.clone(), content: c.clone() }).collect();
    let text = format!("{}\nThis is our conversation so far. Reply with just: ok", build_context(&hist));
    let msg = serde_json::json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":text}]}});
    if live.stdin.write_all(format!("{msg}\n").as_bytes()).await.is_err() || live.stdin.flush().await.is_err() {
        return false;
    }
    loop {
        match tokio::time::timeout(Duration::from_secs(60), live.rx.recv()).await {
            Ok(Some(line)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if v["type"] == "result" {
                        return !v["is_error"].as_bool().unwrap_or(false);
                    }
                }
            }
            _ => return false,
        }
    }
}

/// After a reply: when the process holds TRIM_AT messages (or may hold context we could not clear),
/// rebuild its memory from the last HISTORY_WINDOW exchanges in the background (Claude: /clear then
/// re-prime; Qoder: fresh process then prime). Runs while you are listening/speaking, so the next
/// request normally finds it already done and stays on the fast incremental path.
fn compact_in_background(agent: Agent, mut g: tokio::sync::OwnedMutexGuard<Option<Live>>) {
    tokio::spawn(async move {
        let Some(live) = g.as_mut() else { return };
        if live.transcript.len() < TRIM_AT && !live.needs_reset {
            return;
        }
        let keep: Vec<(String, String)> = live.transcript[live.transcript.len().saturating_sub(HISTORY_WINDOW * 2)..].to_vec();
        if agent == Agent::Claude && !live.needs_reset && clear_claude(live).await {
            live.transcript.clear();
            if prime(live, &keep).await {
                live.transcript = keep;
            }
            return;
        }
        // Qoder (or a failed clear): replace the process while idle, then prime it.
        let (bin, model, sp) = (live.bin.clone(), live.model.clone(), live.system_prompt.clone());
        if let Some(old) = g.take() {
            let _ = std::fs::remove_dir_all(&old.dir);
        }
        if let Ok(mut fresh) = start_agent(agent, &bin, &model, &sp, false).await {
            if prime(&mut fresh, &keep).await {
                fresh.transcript = keep;
            }
            *g = Some(fresh);
        }
    });
}

/// Stop a cancelled turn without losing the warm process: send the CLI's `interrupt` control
/// request (the turn ends in ~30 ms, verified) and swallow what is left in the background. Killing
/// the process instead would make the next reply pay a 3-30 s cold start.
fn drain_in_background(mut g: tokio::sync::OwnedMutexGuard<Option<Live>>) {
    tokio::spawn(async move {
        if let Some(live) = g.as_mut() {
            let ctl = serde_json::json!({
                "type": "control_request",
                "request_id": format!("interrupt-{}", uuid::Uuid::new_v4().simple()),
                "request": { "subtype": "interrupt" }
            });
            let _ = live.stdin.write_all(format!("{ctl}\n").as_bytes()).await;
            let _ = live.stdin.flush().await;
        }
        let ok = loop {
            let Some(live) = g.as_mut() else { break false };
            match tokio::time::timeout(Duration::from_secs(60), live.rx.recv()).await {
                Ok(Some(line)) => {
                    let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                    if v["type"] == "result" {
                        break true;
                    }
                }
                _ => break false, // stuck or exited: drop it below
            }
        };
        if ok {
            // The model still REMEMBERS the interrupted turn, but it is deliberately NOT added to
            // `transcript`. The transcript mirrors what the app's history contains, and a cancelled
            // answer is never saved there; recording it here would make the next "same conversation"
            // check fail and cost a /clear plus a context re-send on the critical path.
            if let Some(live) = g.as_mut() {
                live.last_used = Instant::now();
            }
        } else if let Some(l) = g.take() {
            let _ = std::fs::remove_dir_all(&l.dir);
        }
    });
}

fn text_delta(v: &Value) -> Option<&str> {
    if v["type"] == "stream_event" && v["event"]["delta"]["type"] == "text_delta" {
        return v["event"]["delta"]["text"].as_str();
    }
    None
}

async fn persistent_request(
    agent: Agent,
    app: &AppHandle,
    rid: &str,
    user_message: String,
    system_prompt: String,
    history: Vec<HistoryMsg>,
    images: Vec<String>,
    model: String,
    cli_path: Option<String>,
    cancel_rx: &mut oneshot::Receiver<()>,
) -> Result<(), String> {
    let t_req = Instant::now();
    // Screenshots need the Read tool, which lives in its own (lazily started) warm process.
    let vision = agent == Agent::Claude && !images.is_empty();
    let mut g = slot(agent, vision).lock_owned().await;

    let mut reused = true;
    let need_new = match g.as_mut() {
        Some(l) => !alive(l) || l.model != model || l.transcript.len() >= MAX_TURNS * 2,
        None => true,
    };
    if need_new {
        reused = false;
        if let Some(old) = g.take() {
            let _ = std::fs::remove_dir_all(&old.dir);
        }
        let bin = resolve_bin(agent, cli_path).await?;
        *g = Some(start_agent(agent, &bin, &model, &system_prompt, vision).await?);
    }
    let spawn_ms = if reused { 0 } else { t_req.elapsed().as_millis() as u64 };
    let live = g.as_mut().ok_or("session missing")?;

    // Decide what the process already knows. Fast path: same conversation, send just the message.
    let mut prefix = String::new();
    let hist_pairs: Vec<(String, String)> = history.iter().map(|m| (m.role.clone(), m.content.clone())).collect();
    // Same conversation = the app's window is the tail of what the process remembers (it sends the
    // last few exchanges; the process may hold more). Compare roles and trimmed text.
    let n = hist_pairs.len();
    let tail_matches = n > 0
        && live.transcript.len() >= n
        && live.transcript[live.transcript.len() - n..]
            .iter()
            .zip(&hist_pairs)
            .all(|(a, b)| a.0 == b.0 && a.1.trim() == b.1.trim());
    let fresh_start = n == 0 && live.transcript.is_empty();
    if !(tail_matches || fresh_start) {
        if !live.transcript.is_empty() {
            // New conversation or edited history: wipe what the process remembers.
            let cleared = agent == Agent::Claude && clear_claude(live).await;
            if !cleared {
                prefix.push_str("[Ignore any earlier conversation.]\n");
                live.needs_reset = true;
            }
        }
        if !history.is_empty() {
            prefix.push_str(&build_context(&history));
            prefix.push_str("\nNow reply only to the latest user message below.\n\n");
        }
        live.transcript = hist_pairs;
    }
    if live.system_prompt.trim() != system_prompt.trim() && !system_prompt.trim().is_empty() {
        prefix = format!("[Updated instructions from now on: {}]\n\n{}", system_prompt.trim(), prefix);
        live.system_prompt = system_prompt.clone();
    }

    let image_paths = if images.is_empty() { vec![] } else { save_images(&live.dir, &images)? };
    let text = with_images(format!("{prefix}{user_message}"), &image_paths);

    let msg = serde_json::json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":text}]}});
    let t_sent = Instant::now();
    let line = format!("{}\n", msg);
    if live.stdin.write_all(line.as_bytes()).await.is_err() || live.stdin.flush().await.is_err() {
        *g = None;
        return Err(format!("{} CLI process closed unexpectedly. Try again.", label(agent)));
    }
    live.last_used = Instant::now();

    let mut full = String::new();
    let mut ttft: Option<u64> = None;
    let mut error: Option<String> = None;
    loop {
        tokio::select! {
            _ = &mut *cancel_rx => {
                // Keep the warm process: let this turn finish quietly in the background.
                drain_in_background(g);
                return Ok(());
            }
            line = tokio::time::timeout(Duration::from_secs(180), live.rx.recv()) => {
                let Ok(Some(line)) = line else {
                    let hint = live.stderr.lock().map(|s| s.trim().to_string()).unwrap_or_default();
                    *g = None;
                    return Err(if hint.is_empty() { format!("{} CLI stopped responding.", label(agent)) } else { format!("{} CLI error: {hint}", label(agent)) });
                };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(t) = text_delta(&v) {
                    if ttft.is_none() { ttft = Some(t_sent.elapsed().as_millis() as u64); }
                    full.push_str(t);
                    emit_chunk(app, agent, rid, t);
                } else if v["type"] == "result" {
                    if v["is_error"].as_bool().unwrap_or(false) || v["subtype"].as_str().map(|s| s != "success").unwrap_or(false) {
                        error = Some(v["result"].as_str().map(|s| s.to_string())
                            .or_else(|| v["errors"].as_array().map(|a| a.iter().filter_map(|e| e.as_str()).collect::<Vec<_>>().join("; ")))
                            .unwrap_or_else(|| format!("{} CLI reported an error", label(agent))));
                    } else if full.is_empty() {
                        if let Some(r) = v["result"].as_str() {
                            full.push_str(r);
                            ttft = Some(t_sent.elapsed().as_millis() as u64);
                            emit_chunk(app, agent, rid, r);
                        }
                    }
                    break;
                }
            }
        }
    }
    live.last_used = Instant::now();
    if error.is_none() {
        live.transcript.push(("user".into(), user_message.clone()));
        live.transcript.push(("assistant".into(), full.clone()));
    }
    let _ = app.emit("cli_agent_metrics", Metrics {
        agent: agent.name(), model, reused, spawn_ms, ttft_ms: ttft,
        total_ms: t_req.elapsed().as_millis() as u64, chars: full.chars().count(),
    });
    match error {
        Some(e) => Err(e),
        None => {
            compact_in_background(agent, g);
            Ok(())
        }
    }
}

// ---------- Qoder: one process per message, defensive parsing ----------

async fn qoder_request(
    app: &AppHandle,
    rid: &str,
    user_message: String,
    system_prompt: String,
    history: Vec<HistoryMsg>,
    images: Vec<String>,
    model: String,
    cli_path: Option<String>,
    cancel_rx: &mut oneshot::Receiver<()>,
) -> Result<(), String> {
    let t_req = Instant::now();
    let bin = resolve_bin(Agent::Qoder, cli_path).await?;
    let dir = std::env::temp_dir().join(format!("pluely-qoder-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let image_paths = if images.is_empty() { vec![] } else { save_images(&dir, &images)? };
    let mut prompt = String::new();
    if !history.is_empty() {
        prompt.push_str(&build_context(&history));
        prompt.push_str("\nContinue the conversation. Reply only to the latest user message.\n\n");
    }
    prompt.push_str(&user_message);
    let prompt = with_images(prompt, &image_paths);

    let mut variants: Vec<Vec<String>> = Vec::new();
    for partial in [true, false] {
        let mut a: Vec<String> = vec!["-p".into(), "--output-format".into(), "stream-json".into(), "--no-session-persistence".into(), "--max-turns".into(), (if image_paths.is_empty() { "1" } else { "4" }).into()];
        if partial {
            a.push("--include-partial-messages".into());
        }
        if !model.trim().is_empty() {
            a.extend(["--model".into(), model.trim().to_string()]);
        }
        if !system_prompt.trim().is_empty() {
            a.extend(["--system-prompt".into(), system_prompt.clone()]);
        }
        if image_paths.is_empty() {
            a.extend(["--tools".into(), "".into()]);
        } else {
            // Read-only tools; reading is confined to the working dir (the screenshot folder) by the
            // CLI's default permissions. Nothing is pre-approved.
            a.extend(["--tools".into(), "Read".into()]);
        }
        variants.push(a);
    }

    let mut result: Result<(), String> = Err("Qoder CLI produced no output".into());
    for (i, args) in variants.iter().enumerate() {
        let mut cmd = Command::new(&bin);
        cmd.args(args).current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| format!("Failed to start Qoder CLI: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("no stdin")?;
        let p = prompt.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(p.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut stderr = child.stderr.take().ok_or("no stderr")?;
        let err_task = tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            s
        });
        let t_sent = Instant::now();
        let mut lines = BufReader::new(stdout).lines();
        let (mut full, mut ttft, mut streamed, mut final_text, mut err_msg) = (String::new(), None::<u64>, false, None::<String>, None::<String>);
        let mut raw_text = String::new();
        loop {
            tokio::select! {
                _ = &mut *cancel_rx => { let _ = child.kill().await; let _ = std::fs::remove_dir_all(&dir); return Ok(()); }
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    match serde_json::from_str::<Value>(&line) {
                        Ok(v) => {
                            if let Some(t) = text_delta(&v) {
                                streamed = true;
                                if ttft.is_none() { ttft = Some(t_sent.elapsed().as_millis() as u64); }
                                full.push_str(t);
                                emit_chunk(app, Agent::Qoder, rid, t);
                            } else if v["type"] == "assistant" && !streamed {
                                // non-partial assistant message: text blocks
                                if let Some(arr) = v["message"]["content"].as_array() {
                                    for b in arr { if b["type"] == "text" { if let Some(t) = b["text"].as_str() { final_text.get_or_insert_with(String::new).push_str(t); } } }
                                }
                            } else if v["type"] == "result" {
                                if v["is_error"].as_bool().unwrap_or(false) {
                                    err_msg = Some(v["result"].as_str().unwrap_or("Qoder CLI reported an error").to_string());
                                } else if final_text.is_none() {
                                    final_text = v["result"].as_str().map(|s| s.to_string());
                                }
                            }
                        }
                        Err(_) => { raw_text.push_str(&line); raw_text.push('\n'); } // plain-text output
                    }
                }
            }
        }
        let status = child.wait().await.map_err(|e| e.to_string())?;
        let stderr_txt = err_task.await.unwrap_or_default();
        if !streamed {
            if let Some(t) = final_text.or_else(|| if raw_text.trim().is_empty() { None } else { Some(raw_text.trim().to_string()) }) {
                ttft = Some(t_sent.elapsed().as_millis() as u64);
                emit_chunk(app, Agent::Qoder, rid, &t);
                full = t;
            }
        }
        if let Some(e) = err_msg { result = Err(e); break; }
        if !full.is_empty() {
            let _ = app.emit("cli_agent_metrics", Metrics {
                agent: "qoder", model: model.clone(), reused: false,
                spawn_ms: 0, ttft_ms: ttft, total_ms: t_req.elapsed().as_millis() as u64, chars: full.chars().count(),
            });
            result = Ok(());
            break;
        }
        let low = stderr_txt.to_lowercase();
        if i == 0 && !status.success() && (low.contains("unknown") || low.contains("unrecognized") || low.contains("include-partial")) {
            continue; // retry without --include-partial-messages
        }
        result = Err(if stderr_txt.trim().is_empty() { "Qoder CLI returned nothing. Is it logged in? Run `qodercli` once.".into() } else { format!("Qoder CLI error: {}", stderr_txt.trim()) });
        break;
    }
    let _ = std::fs::remove_dir_all(&dir);
    result
}

// ---------- shared entry point ----------

#[tauri::command]
pub async fn cli_agent_stream(
    app: AppHandle,
    agent: String,
    user_message: String,
    system_prompt: Option<String>,
    history: Option<Vec<HistoryMsg>>,
    images_base64: Option<Vec<String>>,
    model: Option<String>,
    cli_path: Option<String>,
    request_id: Option<String>,
) -> Result<(), String> {
    let a = Agent::parse(&agent)?;
    let rid = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let (tx, mut rx) = oneshot::channel::<()>();
    CANCELS.lock().map_err(|_| "poisoned".to_string())?.insert(rid.clone(), tx);
    let (sp, hist, imgs, model) = (system_prompt.unwrap_or_default(), history.unwrap_or_default(), images_base64.unwrap_or_default(), model.unwrap_or_default());
    let res = match a {
        Agent::Claude => persistent_request(Agent::Claude, &app, &rid, user_message, sp, hist, imgs, model, cli_path, &mut rx).await,
        // Qoder: warm persistent session for text; one-shot (with the Read tool) when screenshots are attached.
        Agent::Qoder if imgs.is_empty() => persistent_request(Agent::Qoder, &app, &rid, user_message, sp, hist, imgs, model, cli_path, &mut rx).await,
        Agent::Qoder => qoder_request(&app, &rid, user_message, sp, hist, imgs, model, cli_path, &mut rx).await,
    };
    CANCELS.lock().map_err(|_| "poisoned".to_string())?.remove(&rid);
    let _ = app.emit("cli_agent_complete", serde_json::json!({ "agent": a.name(), "request_id": rid }));
    res
}

// ---------- status & models (Dev space) ----------

#[derive(Serialize)]
pub struct AgentState {
    /// "cold" (no process), "warming" (started < 8 s ago, never answered), "ready", or "busy"
    state: &'static str,
    model: Option<String>,
    uptime_s: u64,
    idle_s: u64,
}

/// Cheap, non-blocking status of the warm text process (for a live badge in the UI).
#[tauri::command]
pub fn cli_agent_state(agent: String) -> Result<AgentState, String> {
    let a = Agent::parse(&agent)?;
    let s = slot(a, false);
    let Ok(mut g) = s.try_lock() else {
        return Ok(AgentState { state: "busy", model: None, uptime_s: 0, idle_s: 0 });
    };
    let running = g.as_mut().map(alive).unwrap_or(false);
    Ok(match g.as_ref() {
        Some(l) if running => AgentState {
            state: if l.transcript.is_empty() && l.spawned.elapsed() < Duration::from_secs(8) { "warming" } else { "ready" },
            model: Some(l.model.clone()),
            uptime_s: l.spawned.elapsed().as_secs(),
            idle_s: l.last_used.elapsed().as_secs(),
        },
        _ => AgentState { state: "cold", model: None, uptime_s: 0, idle_s: 0 },
    })
}

#[derive(Serialize)]
pub struct AgentStatus {
    installed: bool,
    path: Option<String>,
    version: Option<String>,
    logged_in: Option<bool>,
    detail: String,
}

#[tauri::command]
pub async fn cli_agent_check(agent: String, cli_path: Option<String>) -> Result<AgentStatus, String> {
    let a = Agent::parse(&agent)?;
    let bin = match resolve_bin(a, cli_path).await {
        Ok(b) => b,
        Err(e) => return Ok(AgentStatus { installed: false, path: None, version: None, logged_in: None, detail: e }),
    };
    let ver = Command::new(&bin).arg("--version").output().await.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty());
    let (logged_in, detail) = match a {
        Agent::Claude => {
            let o = Command::new(&bin).args(["auth", "status"]).output().await.ok();
            match o.and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()) {
                Some(v) => (
                    v["loggedIn"].as_bool(),
                    format!("{} via {}", if v["loggedIn"].as_bool() == Some(true) { "Logged in" } else { "Not logged in" }, v["authMethod"].as_str().unwrap_or("unknown")),
                ),
                None => (None, "Could not read login status".into()),
            }
        }
        Agent::Qoder => {
            let o = tokio::time::timeout(Duration::from_secs(30), Command::new(&bin).arg("status").output()).await;
            match o {
                Ok(Ok(o)) => {
                    // `qodercli status` prints "Key: value" lines (Username, User Type, ...).
                    let t = String::from_utf8_lossy(&o.stdout).to_string();
                    let field = |k: &str| t.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string())).filter(|v| !v.is_empty());
                    match field("Username:") {
                        Some(u) => (Some(true), format!("Logged in as {u}{}", field("User Type:").map(|ut| format!(" ({ut})")).unwrap_or_default())),
                        None => (Some(false), "Not logged in. Run `qodercli` once to sign in.".into()),
                    }
                }
                _ => (None, "Login status unknown (run `qodercli` once to sign in)".into()),
            }
        }
    };
    Ok(AgentStatus { installed: true, path: Some(bin.display().to_string()), version: ver, logged_in, detail })
}

#[derive(Serialize)]
pub struct ModelOption {
    id: String,
    label: String,
}

#[tauri::command]
pub async fn cli_agent_models(agent: String, cli_path: Option<String>) -> Result<Vec<ModelOption>, String> {
    let m = |id: &str, label: &str| ModelOption { id: id.into(), label: label.into() };
    match Agent::parse(&agent)? {
        // The CLI has no "list models" command: these are its documented aliases. What your plan
        // allows is enforced by the CLI itself and reported as an error if not permitted.
        Agent::Claude => Ok(vec![
            m("haiku", "Haiku: fastest (~0.6 s to first word)"), m("sonnet", "Sonnet: balanced (~0.9 s)"),
            m("opus", "Opus: most capable, slower"), m("fable", "Fable"), m("", "Account default"),
        ]),
        Agent::Qoder => {
            let mut out = vec![m("", "Account default")];
            if let Ok(bin) = resolve_bin(Agent::Qoder, cli_path).await {
                if let Ok(Ok(o)) = tokio::time::timeout(Duration::from_secs(30), Command::new(&bin).arg("--list-models").output()).await {
                    for l in String::from_utf8_lossy(&o.stdout).lines() {
                        let id = l.trim().trim_start_matches(['-', '*', '•']).trim();
                        let id = id.split_whitespace().next().unwrap_or("");
                        // `--list-models` prints a table: skip its "MODEL" header row.
                        if !id.is_empty() && id.len() < 48 && !id.contains(':') && !id.eq_ignore_ascii_case("model") && !out.iter().any(|x| x.id == id) {
                            out.push(m(id, id));
                        }
                    }
                }
            }
            if out.len() == 1 {
                for t in ["Auto", "Efficient"] {
                    out.push(m(t, t));
                }
            }
            Ok(out)
        }
    }
}
