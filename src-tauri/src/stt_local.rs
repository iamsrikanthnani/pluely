//! Fully local speech-to-text using whisper.cpp (via whisper-rs).
//! Models are ggml files downloaded once from Hugging Face into the app data dir.

use base64::{engine::general_purpose, Engine as _};
use futures_util::StreamExt;
use once_cell::sync::Lazy;
use serde::Serialize;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const MODEL_BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

// Loaded model cache: (model name, context)
static CONTEXT: Lazy<Mutex<Option<(String, Arc<WhisperContext>)>>> = Lazy::new(|| Mutex::new(None));

#[derive(Serialize)]
pub struct ModelStatus {
    pub model: String,
    pub downloaded: bool,
    pub path: String,
}

#[derive(Serialize, Clone)]
struct DownloadProgress {
    model: String,
    downloaded: u64,
    total: u64,
}

fn validate_model_name(model: &str) -> Result<(), String> {
    // Only allow simple names like "base.en", "small", "large-v3-turbo", "small.en-q5_1"
    if model.is_empty()
        || !model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
        || model.contains("..")
    {
        return Err(format!("Invalid model name: {}", model));
    }
    Ok(())
}

fn model_path(app: &AppHandle, model: &str) -> Result<PathBuf, String> {
    validate_model_name(model)?;
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("models");
    Ok(dir.join(format!("ggml-{}.bin", model)))
}

#[tauri::command]
pub fn local_stt_model_status(app: AppHandle, model: String) -> Result<ModelStatus, String> {
    let path = model_path(&app, &model)?;
    Ok(ModelStatus {
        model,
        downloaded: path.exists(),
        path: path.to_string_lossy().to_string(),
    })
}

#[tauri::command]
pub async fn local_stt_download_model(app: AppHandle, model: String) -> Result<String, String> {
    let path = model_path(&app, &model)?;
    let url = format!("{}/ggml-{}.bin", MODEL_BASE_URL, model);
    download_file(&app, &url, &path, &model).await?;
    Ok(path.to_string_lossy().to_string())
}

/// Download `url` to `path` (no-op if it exists), emitting `local-stt-download-progress`.
/// Writes to a temp file and renames, so a partial download is never mistaken for a model.
pub async fn download_file(
    app: &AppHandle,
    url: &str,
    path: &std::path::Path,
    label: &str,
) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    if path.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().ok_or("Invalid path")?).map_err(|e| e.to_string())?;

    let resp = reqwest::get(url)
        .await
        .map_err(|e| format!("Download failed: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Download failed ({}): {}", resp.status(), url));
    }
    let total = resp.content_length().unwrap_or(0);

    let tmp = path.with_extension("part");
    let mut file = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_emit: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Download interrupted: {}", e))?;
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        downloaded += chunk.len() as u64;
        if downloaded - last_emit > 1_000_000 {
            last_emit = downloaded;
            let _ = app.emit(
                "local-stt-download-progress",
                DownloadProgress { model: label.to_string(), downloaded, total },
            );
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    tokio::fs::rename(&tmp, path).await.map_err(|e| e.to_string())?;
    let _ = app.emit(
        "local-stt-download-progress",
        DownloadProgress { model: label.to_string(), downloaded, total: downloaded },
    );
    Ok(())
}

fn get_context(app: &AppHandle, model: &str) -> Result<Arc<WhisperContext>, String> {
    let mut guard = CONTEXT.lock().map_err(|_| "STT state poisoned".to_string())?;
    if let Some((name, ctx)) = guard.as_ref() {
        if name == model {
            return Ok(ctx.clone());
        }
    }
    let path = model_path(app, model)?;
    if !path.exists() {
        return Err(format!(
            "Model '{}' is not downloaded yet. Download it from the speech provider settings.",
            model
        ));
    }
    let ctx = WhisperContext::new_with_params(
        path.to_str().ok_or("Invalid model path")?,
        WhisperContextParameters::default(),
    )
    .map_err(|e| format!("Failed to load model: {}", e))?;
    let ctx = Arc::new(ctx);
    *guard = Some((model.to_string(), ctx.clone()));
    Ok(ctx)
}

/// Decode a 16-bit/32-bit-float WAV (any rate/channels) into 16 kHz mono f32.
pub(crate) fn wav_to_16k_mono(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::new(Cursor::new(bytes))
        .map_err(|e| format!("Invalid WAV audio: {}", e))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;

    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?,
        hound::SampleFormat::Int => {
            let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / max))
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?
        }
    };

    let mono: Vec<f32> = interleaved
        .chunks(channels)
        .map(|f| f.iter().sum::<f32>() / channels as f32)
        .collect();

    if spec.sample_rate == 16000 {
        return Ok(mono);
    }
    // Linear resample to 16 kHz (adequate for speech).
    let ratio = spec.sample_rate as f64 / 16000.0;
    let out_len = (mono.len() as f64 / ratio) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = mono[idx];
        let b = *mono.get(idx + 1).unwrap_or(&a);
        out.push(a + (b - a) * frac);
    }
    Ok(out)
}

#[tauri::command]
pub async fn local_stt_transcribe(
    app: AppHandle,
    audio_base64: String,
    model: String,
    language: Option<String>,
) -> Result<String, String> {
    let b64 = audio_base64.trim();
    let b64 = b64.split_once(',').map(|(_, r)| r).unwrap_or(b64);
    let bytes = general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Failed to decode audio: {}", e))?;

    // Inference is CPU/GPU heavy: keep it off the async runtime threads.
    tokio::task::spawn_blocking(move || {
        let mut samples = wav_to_16k_mono(&bytes)?;
        if samples.len() < 1600 {
            return Ok(String::new()); // < 0.1s of audio
        }
        // Whisper drops the last words when a clip ends abruptly (as VAD clips do):
        // 1s of trailing silence fixes it (verified on real audio).
        samples.extend(std::iter::repeat(0.0f32).take(16000));
        let ctx = get_context(&app, &model)?;
        let mut state = ctx.create_state().map_err(|e| e.to_string())?;

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        // English-only models (*.en) must use "en"; otherwise default to auto-detect.
        let lang = if model.contains(".en") {
            Some("en".to_string())
        } else {
            language.filter(|l| !l.is_empty() && l != "auto")
        };
        params.set_language(lang.as_deref());
        params.set_translate(false);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_blank(true);
        params.set_no_context(true);

        state.full(params, &samples).map_err(|e| format!("Transcription failed: {}", e))?;

        let n = state.full_n_segments().map_err(|e| e.to_string())?;
        let mut text = String::new();
        for i in 0..n {
            text.push_str(&state.full_get_segment_text(i).map_err(|e| e.to_string())?);
        }
        Ok(text.trim().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
