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
