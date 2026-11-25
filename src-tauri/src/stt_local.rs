//! Shared helpers for the local STT engines: resumable-less file download with progress events,
//! and WAV decoding to 16 kHz mono f32.

use futures_util::StreamExt;
use serde::Serialize;
use std::io::Cursor;
use tauri::{AppHandle, Emitter};

#[derive(Serialize, Clone)]
struct DownloadProgress {
    model: String,
    downloaded: u64,
    total: u64,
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

