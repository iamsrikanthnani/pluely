//! Local speech-to-text model manager backed by Handy's model catalog and the `transcribe-cpp`
//! engine (GGUF models). Lists, downloads (resumable, cancellable, SHA-256 verified), deletes and
//! runs models. Models live in `<app_data>/models/catalog/<model id>/<file>.gguf`.

use base64::{engine::general_purpose, Engine as _};
use futures_util::StreamExt;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;
use transcribe_cpp::{Model, RunOptions};

// ---------- catalog data ----------

#[derive(Debug, Clone, Deserialize)]
struct CatalogFile {
    filename: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
struct CatalogCaps {
    #[serde(default)]
    streaming: bool,
    #[serde(default)]
    translate: bool,
    #[serde(default, rename = "languageDetection")]
    language_detection: bool,
}

/// Headline benchmark: word error rate (FLEURS test) and real-time factor on Handy's reference
/// machine (Ryzen 4750U; GPU when measured, else CPU).
#[derive(Debug, Clone, Deserialize)]
struct Bench {
    lang: Option<String>,
    wer: Option<f64>,
    rtf: Option<f64>,
    #[serde(default, rename = "rtfKind")]
    rtf_kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct CatalogModel {
    #[serde(default)]
    bench: Option<Bench>,
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    repository: String,
    revision: String,
    #[serde(default)]
    license: String,
    #[serde(default)]
    family: String,
    #[serde(default)]
    parameters: String,
    #[serde(default)]
    languages: Vec<String>,
    capabilities: CatalogCaps,
    quant: String,
    #[serde(default)]
    curated: bool,
    files: BTreeMap<String, CatalogFile>,
}

static CATALOG: Lazy<Vec<CatalogModel>> = Lazy::new(|| {
    serde_json::from_str(include_str!("stt_catalog.json")).unwrap_or_else(|e| {
        eprintln!("stt_catalog.json is invalid: {e}");
        Vec::new()
    })
});

fn find(id: &str, quant: &str) -> Result<(&'static CatalogModel, &'static CatalogFile), String> {
    let m = CATALOG
        .iter()
        .find(|m| m.id == id)
        .ok_or_else(|| format!("Unknown model: {id}"))?;
    let f = m
        .files
        .get(quant)
        .ok_or_else(|| format!("Model {id} has no {quant} build"))?;
    Ok((m, f))
}

// ---------- paths & transfer state ----------

fn model_dir(app: &AppHandle, id: &str) -> Result<PathBuf, String> {
    // ids come from our own catalog, but never trust a path component from the frontend.
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        return Err("Invalid model id".into());
    }
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("models")
        .join("catalog")
        .join(id))
}

fn model_path(app: &AppHandle, id: &str, f: &CatalogFile) -> Result<PathBuf, String> {
    if f.filename.contains(['/', '\\']) || f.filename.contains("..") {
        return Err("Invalid model filename".into());
    }
    Ok(model_dir(app, id)?.join(&f.filename))
}

fn key(id: &str, quant: &str) -> String {
    format!("{id}::{quant}")
}

/// In-flight downloads: key -> cancel flag.
static ACTIVE: Lazy<Mutex<HashMap<String, Arc<AtomicBool>>>> = Lazy::new(|| Mutex::new(HashMap::new()));

#[derive(Serialize, Clone)]
struct Progress {
    id: String,
    quant: String,
    /// downloading | verifying | done | error | cancelled
    state: &'static str,
    downloaded: u64,
    total: u64,
    error: Option<String>,
}

fn emit(app: &AppHandle, id: &str, quant: &str, state: &'static str, downloaded: u64, total: u64, error: Option<String>) {
    let _ = app.emit(
        "stt-catalog-progress",
        Progress { id: id.into(), quant: quant.into(), state, downloaded, total, error },
    );
}

// ---------- list ----------

#[derive(Serialize)]
pub struct QuantRow {
    quant: String,
    filename: String,
    size: u64,
    downloaded: bool,
    downloading: bool,
    /// Bytes of an interrupted download on disk (resumable).
    partial: u64,
}

#[derive(Serialize)]
pub struct ModelRow {
    id: String,
    name: String,
    description: String,
    family: String,
    parameters: String,
    license: String,
    languages: Vec<String>,
    streaming: bool,
    translate: bool,
    language_detection: bool,
    curated: bool,
    default_quant: String,
    repository: String,
    quants: Vec<QuantRow>,
    /// 0-100, same formulas as Handy: 100*exp(-WER/15); 0 when never benchmarked.
    accuracy_score: u32,
    /// 0-100, same formulas as Handy: 100*(1-exp(-rtf/8)); 10 when never benchmarked.
    speed_score: u32,
    /// Raw benchmark values behind the scores (None when not benchmarked).
    wer: Option<f64>,
    wer_language: Option<String>,
    rtf: Option<f64>,
    rtf_kind: Option<String>,
}

fn accuracy_score(b: &Option<Bench>) -> u32 {
    match b.as_ref().and_then(|b| b.wer) {
        Some(wer) => (100.0 * (-wer / 15.0).exp()).round() as u32,
        None => 0,
    }
}

fn speed_score(b: &Option<Bench>) -> u32 {
    match b.as_ref().and_then(|b| b.rtf) {
        Some(rtf) if rtf > 0.0 => (100.0 * (1.0 - (-rtf / 8.0).exp())).round() as u32,
        _ => 10,
    }
}

#[tauri::command]
pub fn stt_catalog_list(app: AppHandle) -> Result<Vec<ModelRow>, String> {
    let active = ACTIVE.lock().map_err(|_| "state poisoned".to_string())?;
    let mut rows = Vec::with_capacity(CATALOG.len());
    for m in CATALOG.iter() {
        let mut quants = Vec::new();
        for (q, f) in &m.files {
            let path = model_path(&app, &m.id, f)?;
            let part = path.with_extension("gguf.part");
            quants.push(QuantRow {
                quant: q.clone(),
                filename: f.filename.clone(),
                size: f.size,
                downloaded: path.metadata().map(|md| md.len() == f.size).unwrap_or(false),
                downloading: active.contains_key(&key(&m.id, q)),
                partial: part.metadata().map(|md| md.len()).unwrap_or(0),
            });
        }
        // smallest first reads naturally in a dropdown
        quants.sort_by_key(|q| q.size);
        rows.push(ModelRow {
            id: m.id.clone(),
            name: m.name.clone(),
            description: m.description.clone(),
            family: m.family.clone(),
            parameters: m.parameters.clone(),
            license: m.license.clone(),
            languages: m.languages.clone(),
            streaming: m.capabilities.streaming,
            translate: m.capabilities.translate,
            language_detection: m.capabilities.language_detection,
            curated: m.curated,
            default_quant: m.quant.clone(),
            repository: m.repository.clone(),
            quants,
            accuracy_score: accuracy_score(&m.bench),
            speed_score: speed_score(&m.bench),
            wer: m.bench.as_ref().and_then(|b| b.wer),
            wer_language: m.bench.as_ref().and_then(|b| b.lang.clone()),
            rtf: m.bench.as_ref().and_then(|b| b.rtf),
            rtf_kind: m.bench.as_ref().and_then(|b| b.rtf_kind.clone()),
        });
    }
    Ok(rows)
}

// ---------- download / cancel / delete ----------

fn sha256_file(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

async fn do_download(
    app: &AppHandle,
    m: &CatalogModel,
    quant: &str,
    f: &CatalogFile,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let path = model_path(app, &m.id, f)?;
    if path.metadata().map(|md| md.len() == f.size).unwrap_or(false) {
        return Ok(true);
    }
    std::fs::create_dir_all(path.parent().ok_or("bad path")?).map_err(|e| e.to_string())?;
    let part = path.with_extension("gguf.part");

    // Resume an interrupted download when possible.
    let mut have = part.metadata().map(|md| md.len()).unwrap_or(0);
    if have > f.size {
        let _ = std::fs::remove_file(&part);
        have = 0;
    }

    let url = format!("https://huggingface.co/{}/resolve/{}/{}", m.repository, m.revision, f.filename);
    let client = reqwest::Client::new();
    let mut req = client.get(&url);
    if have > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let resp = req.send().await.map_err(|e| format!("Download failed: {e}"))?;
    let status = resp.status();
    let mut file = if status == reqwest::StatusCode::PARTIAL_CONTENT {
        tokio::fs::OpenOptions::new().append(true).open(&part).await.map_err(|e| e.to_string())?
    } else if status.is_success() {
        have = 0; // server ignored Range: start over
        tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?
    } else {
        return Err(format!("Download failed ({status}): {url}"));
    };

    let mut downloaded = have;
    let mut last_emit = std::time::Instant::now();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            file.flush().await.ok();
            return Ok(false); // keep .part so it can resume
        }
        let chunk = chunk.map_err(|e| format!("Download interrupted: {e}"))?;
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        downloaded += chunk.len() as u64;
        if last_emit.elapsed().as_millis() >= 250 {
            last_emit = std::time::Instant::now();
            emit(app, &m.id, quant, "downloading", downloaded, f.size, None);
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);

    emit(app, &m.id, quant, "verifying", downloaded, f.size, None);
    let (p2, expect) = (part.clone(), f.sha256.to_lowercase());
    let actual = tokio::task::spawn_blocking(move || sha256_file(&p2))
        .await
        .map_err(|e| e.to_string())??;
    if actual != expect {
        let _ = std::fs::remove_file(&part);
        return Err("Checksum mismatch: the download was corrupted and has been discarded. Try again.".into());
    }
    tokio::fs::rename(&part, &path).await.map_err(|e| e.to_string())?;
    Ok(true)
}

/// Start (or resume) a download. Returns immediately; follow `stt-catalog-progress` events.
#[tauri::command]
pub async fn stt_catalog_download(app: AppHandle, id: String, quant: String) -> Result<(), String> {
    let (m, f) = find(&id, &quant)?;
    let flag = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE.lock().map_err(|_| "state poisoned".to_string())?;
        if active.contains_key(&key(&id, &quant)) {
            return Ok(()); // already running
        }
        active.insert(key(&id, &quant), flag.clone());
    }
    tauri::async_runtime::spawn(async move {
        let result = do_download(&app, m, &quant, f, &flag).await;
        if let Ok(mut a) = ACTIVE.lock() {
            a.remove(&key(&id, &quant));
        }
        match result {
            Ok(true) => emit(&app, &id, &quant, "done", f.size, f.size, None),
            Ok(false) => emit(&app, &id, &quant, "cancelled", 0, f.size, None),
            Err(e) => emit(&app, &id, &quant, "error", 0, f.size, Some(e)),
        }
    });
    Ok(())
}

#[tauri::command]
pub fn stt_catalog_cancel(id: String, quant: String) -> Result<(), String> {
    if let Some(flag) = ACTIVE.lock().map_err(|_| "state poisoned".to_string())?.get(&key(&id, &quant)) {
        flag.store(true, Ordering::Relaxed);
    }
    Ok(())
}

#[tauri::command]
pub fn stt_catalog_delete(app: AppHandle, id: String, quant: String) -> Result<(), String> {
    let (_, f) = find(&id, &quant)?;
    if ACTIVE.lock().map_err(|_| "state poisoned".to_string())?.contains_key(&key(&id, &quant)) {
        return Err("Cancel the download first".into());
    }
    let path = model_path(&app, &id, f)?;
    // Drop a cached engine handle first so the file is not held open.
    if let Ok(mut g) = LOADED.lock() {
        if g.as_ref().map(|(p, _)| p == &path).unwrap_or(false) {
            *g = None;
        }
    }
    for p in [path.clone(), path.with_extension("gguf.part")] {
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| format!("Could not delete {}: {e}", p.display()))?;
        }
    }
    // remove the model folder if now empty
    if let Ok(dir) = model_dir(&app, &id) {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

// ---------- transcription ----------

/// One loaded model at a time (loading a GGUF is the slow part).
static LOADED: Lazy<Mutex<Option<(PathBuf, Model)>>> = Lazy::new(|| Mutex::new(None));

fn load_model(app: &AppHandle, id: &str, quant: &str) -> Result<Model, String> {
    let (_, f) = find(id, quant)?;
    let path = model_path(app, id, f)?;
    if path.metadata().map(|md| md.len() != f.size).unwrap_or(true) {
        return Err(format!("Model \"{id}\" ({quant}) is not downloaded. Open Speech Models to download it."));
    }
    let mut g = LOADED.lock().map_err(|_| "state poisoned".to_string())?;
    if let Some((p, m)) = g.as_ref() {
        if p == &path {
            return Ok(m.clone());
        }
    }
    let model = Model::load(&path).map_err(|e| format!("Failed to load model: {e}"))?;
    *g = Some((path, model.clone()));
    Ok(model)
}

#[tauri::command]
pub async fn stt_catalog_transcribe(
    app: AppHandle,
    audio_base64: String,
    id: String,
    quant: String,
    language: Option<String>,
) -> Result<String, String> {
    let b64 = audio_base64.trim();
    let b64 = b64.split_once(',').map(|(_, r)| r).unwrap_or(b64);
    let bytes = general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Failed to decode audio: {e}"))?;

    tokio::task::spawn_blocking(move || {
        let mut pcm = crate::stt_local::wav_to_16k_mono(&bytes)?;
        if pcm.len() < 1600 {
            return Ok(String::new());
        }
        // Abruptly-ended clips (VAD cuts) lose their last words without trailing silence.
        pcm.extend(std::iter::repeat(0.0f32).take(16000));

        let model = load_model(&app, &id, &quant)?;
        let mut session = model.session().map_err(|e| e.to_string())?;
        let caps = model.capabilities().map_err(|e| e.to_string())?;
        let mut opts = RunOptions::default();
        // Only pass a language the model actually lists; "auto"/empty means autodetect.
        opts.language = language
            .filter(|l| !l.is_empty() && l != "auto")
            .filter(|l| caps.languages.iter().any(|c| c == l));
        let result = session.run(&pcm, &opts).map_err(|e| format!("Transcription failed: {e}"))?;
        Ok(result.text.trim().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- live streaming (streaming-capable catalog models) ----------
//
// A dedicated worker thread owns the Session and its Stream (a Stream borrows its Session, so the pair
// cannot live in a static). The capture loop pushes audio via `tap_audio` and, at each end of speech,
// queues a flush right behind that utterance's audio via `try_flush`, so the order is exact and the
// next utterance's audio can never leak into this one. The UI receives `stt-live` {text} snapshots
// (committed + tentative) while speaking and one `speech-final` event per finished utterance.

use crate::queue_gate::{QueueGate, Refused, RefusedTail};
use crate::stt_local::{emit_final, Resampler, SpeechFinal};
use std::sync::mpsc as std_mpsc;
use std::time::Instant;
use transcribe_cpp::{CommitPolicy, StreamOptions};

/// About 2 s of audio may wait for the model. Beyond that new audio is refused (the capture loop never
/// blocks), kept in `REFUSED`, and re-transcribed at the endpoint as a gap fill.
static GATE: QueueGate = QueueGate::new(2000);
/// The refused stretch of the utterance in progress (utterances are capped at 30 s upstream).
static REFUSED: Refused = Refused::new(30_000);

/// Stream text followed by a gap fill, without a doubled space when either side is empty.
fn joined(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else if b.is_empty() {
        a.to_string()
    } else {
        format!("{a} {b}")
    }
}

enum LiveCmd {
    Audio { samples: Vec<f32>, sample_rate: u32, ms: u64 },
    /// End of an utterance. `tail` is the stretch the gate refused, present only when there was one.
    Flush { capture_id: u64, utterance_id: u64, tail: Option<RefusedTail>, at: Instant },
    /// The utterance was too short to count: drop the stream's buffered audio.
    Discard,
    Stop,
}

static LIVE_TX: Lazy<Mutex<Option<std_mpsc::Sender<LiveCmd>>>> = Lazy::new(|| Mutex::new(None));
static LIVE_ACTIVE: AtomicBool = AtomicBool::new(false);
static LIVE_THREAD: Lazy<Mutex<Option<std::thread::JoinHandle<()>>>> = Lazy::new(|| Mutex::new(None));

/// Called by the capture loop for every audio hop; a cheap no-op unless a live stream is running. Never blocks.
pub fn tap_audio(mono: &[f32], sample_rate: u32) {
    if !LIVE_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let Some(ms) = GATE.admit(mono.len(), sample_rate) else {
        REFUSED.push(mono, sample_rate);
        return;
    };
    let sent = LIVE_TX
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|tx| tx.send(LiveCmd::Audio { samples: mono.to_vec(), sample_rate, ms }).is_ok()))
        .unwrap_or(false);
    if !sent {
        GATE.release(ms);
    }
}

/// End of an utterance: if a catalog stream is live, queue its flush (in order, behind the audio) and
/// return true; the final text arrives as a `speech-final` event. False when not live (one-shot path).
pub fn try_flush(app: &AppHandle, capture_id: u64, utterance_id: u64, at: Instant) -> bool {
    if !LIVE_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let overloaded = GATE.take_overload();
    let tail = REFUSED.take();
    let tail = (overloaded && !tail.samples.is_empty() && tail.sample_rate > 0).then_some(tail);
    if let Some(t) = &tail {
        let ms = (t.samples.len() as u64 * 1000) / t.sample_rate as u64;
        let _ = app.emit(
            "stt-overload",
            serde_json::json!({ "capture_id": capture_id, "utterance_id": utterance_id, "engine": "catalog", "dropped_ms": ms, "truncated": t.truncated }),
        );
    }
    LIVE_TX
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|tx| tx.send(LiveCmd::Flush { capture_id, utterance_id, tail, at }).is_ok()))
        .unwrap_or(false)
}

/// Drop whatever the live stream buffered for a too-short utterance (in order, behind its audio).
pub fn discard() {
    if !LIVE_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    GATE.take_overload();
    REFUSED.clear();
    if let Ok(g) = LIVE_TX.lock() {
        if let Some(tx) = g.as_ref() {
            let _ = tx.send(LiveCmd::Discard);
        }
    }
}

fn stop_live() {
    LIVE_ACTIVE.store(false, Ordering::Relaxed);
    GATE.reset();
    REFUSED.clear();
    if let Ok(mut g) = LIVE_TX.lock() {
        if let Some(tx) = g.take() {
            let _ = tx.send(LiveCmd::Stop);
        }
    }
}

/// Start live transcription with a streaming-capable catalog model. Errors (without side effects)
/// if the model cannot stream; callers then fall back to one-shot transcription per utterance.
#[tauri::command]
pub async fn stt_catalog_stream_start(app: AppHandle, id: String, quant: String) -> Result<(), String> {
    let app2 = app.clone();
    let model = tokio::task::spawn_blocking(move || load_model(&app2, &id, &quant))
        .await
        .map_err(|e| e.to_string())??;
    let caps = model.capabilities().map_err(|e| e.to_string())?;
    if !caps.supports_streaming {
        return Err("This model does not support live streaming.".into());
    }
    stop_live();
    GATE.reset();
    REFUSED.clear();

    let (tx, rx) = std_mpsc::channel::<LiveCmd>();
    let (ready_tx, ready_rx) = std_mpsc::channel::<Result<(), String>>();
    let worker = std::thread::spawn(move || {
        let mut session = match model.session() {
            Ok(s) => s,
            Err(e) => {
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
        };
        let opts = StreamOptions { commit_policy: CommitPolicy::Auto, ..Default::default() };
        let mut first = true;
        // One Stream per utterance: a flush finalizes it and the next audio starts a fresh one.
        loop {
            let mut stream = match session.stream(&RunOptions::default(), &opts) {
                Ok(s) => s,
                Err(e) => {
                    if first {
                        let _ = ready_tx.send(Err(e.to_string()));
                    }
                    return;
                }
            };
            if first {
                let _ = ready_tx.send(Ok(()));
                first = false;
            }
            let mut rs = Resampler::new();
            let mut shown = String::new();
            let mut fed = false;
            // (capture_id, utterance_id, refused stretch, endpoint time, stream text): set when audio was refused
            let mut fallback: Option<(u64, u64, RefusedTail, Instant, Result<String, String>)> = None;
            loop {
                match rx.recv() {
                    Ok(LiveCmd::Audio { samples, sample_rate, ms }) => {
                        GATE.release(ms);
                        let pcm = rs.push(&samples, sample_rate);
                        if pcm.is_empty() {
                            continue;
                        }
                        fed = true;
                        match stream.feed(&pcm) {
                            Ok(u) if u.committed_changed || u.tentative_changed => {
                                let t = stream.text().display();
                                if t != shown {
                                    let _ = app.emit("stt-live", serde_json::json!({ "text": t.trim() }));
                                    shown = t;
                                }
                            }
                            Ok(_) => {}
                            Err(e) => {
                                let _ = app.emit("stt-error", format!("Live transcription failed: {e}"));
                            }
                        }
                    }
                    Ok(LiveCmd::Flush { capture_id, utterance_id, tail, at }) => {
                        // What the stream did hear is worth keeping whether or not a gap follows it, so
                        // finalize it here and refill only the refused stretch once the lease is free.
                        let live = if fed {
                            let _ = stream.feed(&vec![0.0f32; 8000]); // trailing silence commits the last words
                            stream
                                .finalize()
                                .map(|_| stream.text().full.trim().to_string())
                                .map_err(|e| format!("Live transcription failed: {e}"))
                        } else {
                            Ok(String::new())
                        };
                        if let Some(tail) = tail {
                            fallback = Some((capture_id, utterance_id, tail, at, live));
                        } else {
                            let (text, error) = match live {
                                Ok(t) => (t, None),
                                Err(e) => (String::new(), Some(e)),
                            };
                            emit_final(&app, SpeechFinal { capture_id, utterance_id, text, native_ms: at.elapsed().as_millis() as u64, source: "live", error });
                        }
                        let _ = app.emit("stt-live", serde_json::json!({ "text": "" }));
                        break; // drop this stream; a new one starts for the next utterance
                    }
                    Ok(LiveCmd::Discard) => {
                        let _ = app.emit("stt-live", serde_json::json!({ "text": "" }));
                        break; // drop the stream without a result; a fresh one starts next time
                    }
                    Ok(LiveCmd::Stop) | Err(_) => return,
                }
            }
            drop(stream); // releases the compute lease so a one-shot run is allowed
            if let Some((capture_id, utterance_id, tail, at, live)) = fallback {
                // Only the refused stretch is re-run: a whole-utterance re-transcription costs about as
                // much as listening to it did, which is the very backlog this was meant to remove.
                let pcm = Resampler::new().push(&tail.samples, tail.sample_rate);
                let gap = session
                    .run(&pcm, &RunOptions::default())
                    .map(|r| r.text.trim().to_string())
                    .map_err(|e| format!("Transcription failed: {e}"));
                let (text, source, error) = match (live, gap) {
                    (Ok(l), Ok(g)) => {
                        let source = if l.is_empty() || g.is_empty() { "live" } else { "merged" };
                        (joined(&l, &g), source, None)
                    }
                    (Ok(l), Err(e)) => (l, "live", Some(format!("Could not refill the dropped stretch: {e}"))),
                    (Err(le), Ok(g)) => (g, "live", Some(le)),
                    (Err(le), Err(ge)) => (String::new(), "live", Some(format!("{le}; {ge}"))),
                };
                emit_final(&app, SpeechFinal { capture_id, utterance_id, text, native_ms: at.elapsed().as_millis() as u64, source, error });
            }
        }
    });
    if let Ok(mut t) = LIVE_THREAD.lock() {
        *t = Some(worker);
    }
    ready_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .map_err(|_| "Live stream did not start".to_string())??;
    *LIVE_TX.lock().map_err(|_| "state poisoned".to_string())? = Some(tx);
    LIVE_ACTIVE.store(true, Ordering::Relaxed);
    Ok(())
}

#[tauri::command]
pub fn stt_catalog_stream_stop() {
    stop_live();
}

/// Release every loaded speech model. Call when the app exits: ggml's Metal backend asserts if a model
/// is still loaded when the process runs its static destructors, which made quitting abort.
pub fn shutdown() {
    stop_live();
    if let Ok(mut t) = LIVE_THREAD.lock() {
        if let Some(h) = t.take() {
            let _ = h.join(); // the worker drops its session and model on Stop
        }
    }
    if let Ok(mut g) = LOADED.lock() {
        *g = None;
    }
}
