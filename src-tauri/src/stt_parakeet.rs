//! Local English multi-speaker streaming ASR: NVIDIA Parakeet multitalker (int8 ONNX) via parakeet-rs.
//!
//! Models live in `<app_data>/models/parakeet-multitalker/`. The ASR files are an int8 ONNX
//! export of NVIDIA's model; the Nemotron-3 (Sortformer v3) diarization model is also required.

use crate::stt_local::{download_file, wav_to_16k_mono};
use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use parakeet_rs::multitalker::{LatencyMode, MultitalkerASR, SpeakerTranscript};
use parakeet_rs::ExecutionConfig;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{mpsc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

// Sources documented in parakeet-rs's own multitalker example.
const ASR_REPO: &str = "https://huggingface.co/smcleod/multitalker-parakeet-streaming-0.6b-v1-onnx-int8/resolve/main";
const SORTFORMER_URL: &str = "https://huggingface.co/altunenes/parakeet-rs/resolve/main/nemotron-3-diarization/nemotron3_diar_v3.onnx";

const FILES: [(&str, &str); 3] = [
    ("encoder.int8.onnx", "encoder.int8.onnx"),
    ("decoder_joint.int8.onnx", "decoder_joint.int8.onnx"),
    ("tokenizer.model", "tokenizer.model"),
];
const SORTFORMER_FILE: &str = "sortformer.onnx";

struct Session {
    asr: MultitalkerASR,
    /// Samples received but not yet a full chunk.
    pending: Vec<f32>,
    streaming: bool,
    /// Text produced since the last `flush` (one utterance), per speaker.
    utterance: Vec<SpeakerText>,
}

/// ONNX Runtime allows exactly one environment per process; build it once and share it.
static EXEC_CONFIG: Lazy<Result<ExecutionConfig, String>> = Lazy::new(|| {
    parakeet_rs::ort::init()
        .build()
        .map(|env| ExecutionConfig::new().with_environment(env))
        .map_err(|e| format!("Failed to initialise ONNX Runtime: {}", e))
});

static SESSION: Lazy<Mutex<Option<Session>>> = Lazy::new(|| Mutex::new(None));
/// Second session for one-shot clips that arrive while the main session is streaming.
static ONESHOT: Lazy<Mutex<Option<Session>>> = Lazy::new(|| Mutex::new(None));

#[derive(Serialize)]
pub struct ParakeetStatus {
    pub downloaded: bool,
    pub missing: Vec<String>,
    pub dir: String,
}

#[derive(Serialize, Clone)]
pub struct SpeakerText {
    pub speaker: usize,
    pub text: String,
}

fn model_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("models")
        .join("parakeet-multitalker"))
}

#[tauri::command]
pub fn local_parakeet_model_status(app: AppHandle) -> Result<ParakeetStatus, String> {
    let dir = model_dir(&app)?;
    let mut missing: Vec<String> = FILES
        .iter()
        .map(|(f, _)| f.to_string())
        .filter(|f| !dir.join(f).exists())
        .collect();
    if !dir.join(SORTFORMER_FILE).exists() {
        missing.push(SORTFORMER_FILE.to_string());
    }
    Ok(ParakeetStatus {
        downloaded: missing.is_empty(),
        missing,
        dir: dir.to_string_lossy().to_string(),
    })
}

#[tauri::command]
pub async fn local_parakeet_download_models(app: AppHandle) -> Result<(), String> {
    let dir = model_dir(&app)?;
    for (remote, local) in FILES {
        download_file(&app, &format!("{}/{}", ASR_REPO, remote), &dir.join(local), local).await?;
    }
    download_file(&app, SORTFORMER_URL, &dir.join(SORTFORMER_FILE), SORTFORMER_FILE).await?;
    Ok(())
}

fn load_session(app: &AppHandle) -> Result<Session, String> {
    let status = local_parakeet_model_status(app.clone())?;
    if !status.downloaded {
        return Err(format!(
            "Parakeet models not downloaded (missing: {}).",
            status.missing.join(", ")
        ));
    }
    let dir = model_dir(app)?;
    let mut asr = MultitalkerASR::from_pretrained(
        &dir,
        dir.join(SORTFORMER_FILE),
        Some(EXEC_CONFIG.clone()?),
    )
        .map_err(|e| format!("Failed to load Parakeet: {}", e))?;
    asr.set_latency_mode(LatencyMode::Normal);
    Ok(Session { asr, pending: Vec::new(), streaming: false, utterance: Vec::new() })
}

fn join_speakers(parts: &[SpeakerTranscript], label: bool) -> String {
    let mut parts: Vec<&SpeakerTranscript> = parts.iter().filter(|p| !p.text.trim().is_empty()).collect();
    parts.sort_by_key(|p| p.speaker_id);
    // Single speaker (or labels off): plain text, like every other STT provider.
    if !label || parts.len() <= 1 {
        return parts.iter().map(|p| p.text.trim()).collect::<Vec<_>>().join(" ");
    }
    parts
        .iter()
        .map(|p| format!("Speaker {}: {}", p.speaker_id + 1, p.text.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One-shot transcription of a finished clip (the path Pluely's VAD / recorder uses today).
#[tauri::command]
pub async fn local_parakeet_transcribe(
    app: AppHandle,
    audio_base64: String,
    label_speakers: Option<bool>,
) -> Result<String, String> {
    let b64 = audio_base64.trim();
    let b64 = b64.split_once(',').map(|(_, r)| r).unwrap_or(b64);
    let bytes = general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Failed to decode audio: {}", e))?;

    tokio::task::spawn_blocking(move || {
        let samples = wav_to_16k_mono(&bytes)?;
        if samples.len() < 1600 {
            return Ok(String::new());
        }
        // While a live stream is running on the main session, one-shot clips (your microphone) use a
        // second, reusable session, loaded once. They must neither wait on nor disturb the stream.
        let streaming = SESSION
            .lock()
            .map(|g| g.as_ref().map(|s| s.streaming).unwrap_or(false))
            .map_err(|_| "STT state poisoned".to_string())?;
        let slot: &Mutex<Option<Session>> = if streaming { &ONESHOT } else { &SESSION };
        let mut guard = slot.lock().map_err(|_| "STT state poisoned".to_string())?;
        if guard.is_none() {
            *guard = Some(load_session(&app)?);
        }
        let session = guard.as_mut().unwrap();
        let out = session
            .asr
            .transcribe_audio_multitalker(&samples)
            .map_err(|e| format!("Transcription failed: {}", e))?;
        Ok(join_speakers(&out, label_speakers.unwrap_or(false)))
    })
    .await
    .map_err(|e| e.to_string())?
}


/// Run the model over every full chunk in `session.pending`, emitting `stt-partial` deltas.
fn process_pending(app: &AppHandle, session: &mut Session) -> Result<(), String> {
    let chunk = session.asr.chunk_audio_samples();
    while session.pending.len() >= chunk {
        let frame: Vec<f32> = session.pending.drain(..chunk).collect();
        let out = session
            .asr
            .transcribe_chunk(&frame)
            .map_err(|e| format!("Streaming failed: {}", e))?;
        let deltas: Vec<SpeakerText> = out
            .into_iter()
            .filter(|p| !p.text.is_empty())
            .map(|p| SpeakerText { speaker: p.speaker_id, text: p.text })
            .collect();
        if !deltas.is_empty() {
            session.utterance.extend(deltas.iter().cloned());
            let _ = app.emit("stt-partial", deltas);
        }
    }
    Ok(())
}

// ---- Live tap: the audio capture loop pushes mono samples here (non-blocking) ----

struct TapMsg {
    samples: Vec<f32>,
    sample_rate: u32,
}

static TAP: Lazy<Mutex<Option<mpsc::Sender<TapMsg>>>> = Lazy::new(|| Mutex::new(None));
static TAP_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called from the capture loop for every audio hop. Cheap no-op unless a stream is live.
pub fn tap_audio(mono: &[f32], sample_rate: u32) {
    if !TAP_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Ok(guard) = TAP.lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(TapMsg { samples: mono.to_vec(), sample_rate });
        }
    }
}

fn spawn_tap_worker(app: AppHandle) {
    let (tx, rx) = mpsc::channel::<TapMsg>();
    *TAP.lock().unwrap() = Some(tx);
    std::thread::spawn(move || {
        // Streaming linear resampler to 16 kHz (position carried across messages).
        let mut pos: f64 = 0.0;
        let mut last: f32 = 0.0;
        while let Ok(msg) = rx.recv() {
            let ratio = msg.sample_rate as f64 / 16000.0;
            let mut out: Vec<f32> = Vec::with_capacity((msg.samples.len() as f64 / ratio) as usize + 1);
            // Virtual sequence: [last, samples...]; pos indexes into it.
            while pos + 1.0 < (msg.samples.len() as f64) + 1.0 {
                let i = pos as usize;
                let a = if i == 0 { last } else { msg.samples[i - 1] };
                let b = msg.samples[i];
                let f = (pos - i as f64) as f32;
                out.push(a + (b - a) * f);
                pos += ratio;
            }
            pos -= msg.samples.len() as f64;
            if let Some(l) = msg.samples.last() {
                last = *l;
            }
            if out.is_empty() {
                continue;
            }
            if let Ok(mut guard) = SESSION.lock() {
                if let Some(session) = guard.as_mut().filter(|s| s.streaming) {
                    session.pending.extend_from_slice(&out);
                    if let Err(e) = process_pending(&app, session) {
                        let _ = app.emit("stt-error", e);
                    }
                }
            }
        }
    });
}

/// Flush the tail of the current utterance with silence and return its text (clears it).
/// Call this when the VAD reports end-of-speech.
#[tauri::command]
pub async fn local_parakeet_stream_flush(
    app: AppHandle,
    label_speakers: Option<bool>,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let mut guard = SESSION.lock().map_err(|_| "STT state poisoned".to_string())?;
        let Some(session) = guard.as_mut().filter(|s| s.streaming) else {
            return Ok(String::new());
        };
        // Pad out the partial chunk, then add enough silence to flush the decoder lag.
        let chunk = session.asr.chunk_audio_samples();
        let rem = session.pending.len() % chunk;
        if rem != 0 {
            let pad = chunk - rem;
            session.pending.extend(std::iter::repeat(0.0f32).take(pad));
        }
        session.pending.extend(std::iter::repeat(0.0f32).take(chunk * 2));
        process_pending(&app, session)?;

        let parts = std::mem::take(&mut session.utterance);
        let mut by_spk: std::collections::BTreeMap<usize, String> = Default::default();
        for p in parts {
            by_spk.entry(p.speaker).or_default().push_str(&p.text);
        }
        let label = label_speakers.unwrap_or(false) && by_spk.len() > 1;
        let text = by_spk
            .into_iter()
            .map(|(spk, t)| if label { format!("Speaker {}: {}", spk + 1, t.trim()) } else { t.trim().to_string() })
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(if label { "\n" } else { " " });
        Ok(text)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Begin a live stream. Feed audio with `local_parakeet_stream_feed`; results arrive as
/// `stt-partial` events (`Vec<SpeakerText>` deltas) and the full text on `stt-final` at stop.
#[tauri::command]
pub async fn local_parakeet_stream_start(app: AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let mut guard = SESSION.lock().map_err(|_| "STT state poisoned".to_string())?;
        let mut session = match guard.take() {
            Some(s) => s,
            None => load_session(&app)?,
        };
        session.asr.reset();
        session.pending.clear();
        session.utterance.clear();
        session.streaming = true;
        *guard = Some(session);
        drop(guard);
        spawn_tap_worker(app.clone());
        TAP_ACTIVE.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Feed little-endian f32 mono 16 kHz PCM (base64). Emits `stt-partial` when text is produced.
#[tauri::command]
pub async fn local_parakeet_stream_feed(app: AppHandle, pcm_base64: String) -> Result<(), String> {
    let raw = general_purpose::STANDARD
        .decode(pcm_base64.trim())
        .map_err(|e| format!("Failed to decode PCM: {}", e))?;
    if raw.len() % 4 != 0 {
        return Err("PCM length must be a multiple of 4 bytes (f32)".to_string());
    }
    let samples: Vec<f32> = raw
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();

    tokio::task::spawn_blocking(move || {
        let mut guard = SESSION.lock().map_err(|_| "STT state poisoned".to_string())?;
        let session = guard
            .as_mut()
            .filter(|s| s.streaming)
            .ok_or("Stream not started")?;
        session.pending.extend_from_slice(&samples);
        process_pending(&app, session)?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// End the stream, flush the tail with silence and return/emit the final transcript.
#[tauri::command]
pub async fn local_parakeet_stream_stop(
    app: AppHandle,
    label_speakers: Option<bool>,
) -> Result<String, String> {
    TAP_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
    *TAP.lock().map_err(|_| "tap poisoned".to_string())? = None; // ends the worker thread
    tokio::task::spawn_blocking(move || {
        let mut guard = SESSION.lock().map_err(|_| "STT state poisoned".to_string())?;
        let Some(session) = guard.as_mut().filter(|s| s.streaming) else {
            return Ok(String::new());
        };
        let chunk = session.asr.chunk_audio_samples();
        let mut tail = std::mem::take(&mut session.pending);
        tail.resize(chunk, 0.0);
        let _ = session.asr.transcribe_chunk(&tail);
        for _ in 0..3 {
            let _ = session.asr.transcribe_chunk(&vec![0.0f32; chunk]);
        }
        session.streaming = false;
        let text = join_speakers(&session.asr.get_transcripts(), label_speakers.unwrap_or(true));
        let _ = app.emit("stt-final", text.clone());
        Ok(text)
    })
    .await
    .map_err(|e| e.to_string())?
}
