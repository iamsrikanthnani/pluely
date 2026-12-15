//! Throwaway benchmark (not part of the app): real audio through both live speech engines.
//!
//! Measures what the pipeline costs on this machine: model throughput vs real time, the backlog the
//! OLD unbounded queue piles up between the end of speech and the final transcript, and what the NEW
//! 2 s gate does instead. Hops of 1024 device samples arrive at 1x real time, exactly as the capture
//! loop feeds them; the model consumes whatever has arrived, as fast as it can.
//!
//! cargo run --release --example bench_listen -- <parakeet|catalog> <wav> <model-path>

use parakeet_rs::multitalker::{LatencyMode, MultitalkerASR, SpeakerTranscript};
use parakeet_rs::ExecutionConfig;
use std::collections::VecDeque;
use std::io::Cursor;
use std::time::{Duration, Instant};
use transcribe_cpp::{CommitPolicy, RunOptions, StreamOptions};

const GATE_MS: u64 = 2000;
const HOP: usize = 1024; // device-rate samples, as in the VAD capture loop

fn read_wav(path: &str) -> (Vec<f32>, u32) {
    let mut r = hound::WavReader::new(Cursor::new(std::fs::read(path).unwrap())).unwrap();
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
    let interleaved: Vec<f32> = r.samples::<i32>().map(|s| s.unwrap() as f32 / max).collect();
    let mono: Vec<f32> = interleaved.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
    (mono, spec.sample_rate)
}

/// Same shape as the app's streaming resampler (phase carried across calls).
struct Rs {
    pos: f64,
    last: f32,
}
impl Rs {
    fn new() -> Self {
        Rs { pos: 0.0, last: 0.0 }
    }
    fn push(&mut self, input: &[f32], sr: u32) -> Vec<f32> {
        if sr == 16000 {
            return input.to_vec();
        }
        let ratio = sr as f64 / 16000.0;
        let mut out = Vec::with_capacity((input.len() as f64 / ratio) as usize + 1);
        while self.pos < input.len() as f64 {
            let i = self.pos as usize;
            let a = if i == 0 { self.last } else { input[i - 1] };
            let b = input[i];
            out.push(a + (b - a) * (self.pos - i as f64) as f32);
            self.pos += ratio;
        }
        self.pos -= input.len() as f64;
        if let Some(l) = input.last() {
            self.last = *l;
        }
        out
    }
}

const fn ms_of(samples: usize, sr: u32) -> u64 {
    (samples as u64 * 1000) / sr as u64
}

/// Device-rate samples -> 16 kHz hops, as the tap sees them.
fn hops(samples: &[f32], sr: u32) -> Vec<Vec<f32>> {
    let mut rs = Rs::new();
    samples.chunks(HOP).map(|h| rs.push(h, sr)).collect()
}

#[derive(Default)]
struct Sim {
    model_ms: u64,
    refused_ms: u64,
    /// Peak audio sitting in the mpsc channel, i.e. exactly what QueueGate counts.
    max_gate_ms: u64,
    /// Peak audio waiting for the model: channel plus the session's un-merged `pending` buffer.
    max_wait_ms: u64,
    backlog_at_end_ms: u64,
    drain_after_end_ms: u64,
    first_text_ms: u64,
    /// The refused audio itself, so the gap fill can be transcribed and timed for real.
    refused: Vec<f32>,
}

/// Faithful replay of the app's threading: hops arrive at 1x real time, `tap_audio` admits them through
/// the gate into an unbounded channel, and ONE worker thread pops one hop, calls `GATE.release(ms)`
/// (so the gate stops counting it even though the model has not seen it yet), appends it to `pending`,
/// then runs the model on every complete chunk. `unit` is the model's batching granularity (0 = feed
/// everything pending, as transcribe-cpp does). `drain_after_end_ms` answers "how long does the model
/// keep working after speech stopped?" — pure added latency on the final transcript.
fn run_paced(
    hops: &[Vec<f32>],
    unit: usize,
    gate: Option<u64>,
    mut feed: impl FnMut(&[f32]),
) -> (Sim, u64) {
    let total = hops.len();
    let mut due = Vec::with_capacity(total);
    let mut acc = 0u64;
    for h in hops {
        acc += ms_of(h.len(), 16000).max(1);
        due.push(acc);
    }
    let audio_ms = acc;
    let mut out = Sim::default();
    let mut channel: std::collections::VecDeque<(usize, u64)> = VecDeque::new(); // (hop index, ms)
    let mut pending: Vec<f32> = Vec::new();
    let mut gate_ms = 0u64; // what QueueGate sees
    let mut arrived = 0usize;
    let t0 = Instant::now();
    let mut ended_at: Option<Instant> = None;

    loop {
        let wall_ms = t0.elapsed().as_millis() as u64;
        while arrived < total && wall_ms >= due[arrived] {
            let m = ms_of(hops[arrived].len(), 16000).max(1);
            if gate.map(|g| gate_ms != 0 && gate_ms + m > g).unwrap_or(false) {
                out.refused_ms += m; // refused: the capture loop never waits, the utterance is flagged
                out.refused.extend_from_slice(&hops[arrived]);
            } else {
                channel.push_back((arrived, m));
                gate_ms += m;
                out.max_gate_ms = out.max_gate_ms.max(gate_ms);
            }
            let waiting = gate_ms + ms_of(pending.len(), 16000);
            out.max_wait_ms = out.max_wait_ms.max(waiting);
            arrived += 1;
            if arrived == total && ended_at.is_none() {
                ended_at = Some(Instant::now());
                out.backlog_at_end_ms = waiting;
            }
        }
        if let Some((i, m)) = channel.pop_front() {
            gate_ms -= m; // GATE.release, before the model touches it
            pending.extend_from_slice(&hops[i]);
            loop {
                // stt_parakeet::process_pending feeds ONLY whole chunks (`while pending.len() >= chunk`);
                // stt_catalog feeds each hop straight to the stream (unit == 0).
                if unit != 0 && pending.len() < unit {
                    break;
                }
                let take = if unit == 0 { pending.len() } else { unit };
                if take == 0 {
                    break;
                }
                let chunk: Vec<f32> = pending.drain(..take).collect();
                let t = Instant::now();
                feed(&chunk);
                out.model_ms += t.elapsed().as_millis() as u64;
            }
        }
        // The residual partial chunk stays in `pending` until the endpoint flush, which is timed
        // separately, so an empty channel means this utterance's live path is done.
        let settled = channel.is_empty() && pending.len() < unit.max(1);
        if ended_at.is_some() && settled {
            out.drain_after_end_ms = ended_at.map(|e| e.elapsed().as_millis() as u64).unwrap_or(0);
            return (out, audio_ms);
        }
        if wall_ms > audio_ms + 180_000 {
            return (out, audio_ms);
        }
        if channel.is_empty() && arrived < total {
            let wait = due[arrived].saturating_sub(wall_ms);
            if wait > 0 {
                std::thread::sleep(Duration::from_millis(wait));
            }
        }
    }
}

fn rtf(model_ms: u64, audio_ms: u64) -> f64 {
    model_ms as f64 / audio_ms.max(1) as f64
}

fn report(tag: &str, s: &Sim) {
    println!(
        "  {tag}: model busy {} ms | refused {} ms | gate peak {} ms | audio waiting peak {} ms | waiting at endpoint {} ms | model keeps working {} ms AFTER speech ends",
        s.model_ms,
        s.refused_ms,
        s.max_gate_ms,
        s.max_wait_ms,
        s.backlog_at_end_ms,
        s.drain_after_end_ms
    );
}

fn trim(s: &str) -> String {
    let t = s.trim();
    if t.chars().count() > 220 {
        format!("{}…", t.chars().take(220).collect::<String>())
    } else {
        t.to_string()
    }
}

fn join(parts: &[SpeakerTranscript]) -> String {
    let mut v: Vec<String> = parts
        .iter()
        .filter(|p| !p.text.trim().is_empty())
        .map(|p| format!("S{}:{}", p.speaker_id, p.text.trim()))
        .collect();
    v.sort();
    v.join(" ")
}

fn main() {
    let mut args = std::env::args().skip(1);
    let engine = args.next().expect("usage: bench_listen <parakeet|catalog> <wav> <model-path>");
    let wav = args.next().expect("wav path");
    let model = args.next().expect("model path");
    let (samples, sr) = read_wav(&wav);
    let audio_ms = ms_of(samples.len(), sr);
    let pcm = {
        let mut rs = Rs::new();
        rs.push(&samples, sr)
    };
    println!("== {engine} | {wav}: {} ms @ {sr} Hz -> {} ms at 16 kHz ==", audio_ms, ms_of(pcm.len(), 16000));
    match engine.as_str() {
        "parakeet" => bench_parakeet(&pcm, audio_ms, &model),
        "catalog" => bench_catalog(&pcm, audio_ms, &model),
        // What the OLD path cost natively: encode the utterance to WAV and base64 it into an event.
        "wavcost" => {
            // Verbatim copy of speaker::commands::samples_to_wav_b64, the OLD path's native half.
            let t = Instant::now();
            let mut cursor = std::io::Cursor::new(Vec::new());
            let mut writer = hound::WavWriter::new(
                &mut cursor,
                hound::WavSpec {
                    channels: 1,
                    sample_rate: sr,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            for &s in &samples {
                let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                writer.write_sample(v).unwrap();
            }
            writer.finalize().unwrap();
            let wav_ms = t.elapsed().as_millis() as u64;
            let t = Instant::now();
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(cursor.into_inner());
            let b64_ms = t.elapsed().as_millis() as u64;
            println!(
                "  WAV encode: {wav_ms} ms | base64: {b64_ms} ms -> {} KB of event payload for {} ms of audio",
                b64.len() / 1024,
                audio_ms
            );
            let t = Instant::now();
            let json = serde_json::json!({ "capture_id": 1u64, "utterance_id": 1u64, "wav_b64": b64 }).to_string();
            let parse: serde_json::Value = serde_json::from_str(&json).unwrap();
            println!(
                "  json serialize + parse of the event: {} ms ({} KB)",
                t.elapsed().as_millis(),
                json.len() / 1024
            );
            println!("  (parse back a string: {} chars)", parse["wav_b64"].as_str().unwrap().len());
        }
        other => panic!("unknown engine {other}"),
    }
}

fn bench_parakeet(pcm: &[f32], audio_ms: u64, model: &str) {
    let dir = std::path::PathBuf::from(model);
    let env = parakeet_rs::ort::init().build().expect("ort init");
    let cfg = ExecutionConfig::new().with_environment(env);

    let t = Instant::now();
    let mut asr = MultitalkerASR::from_pretrained(&dir, dir.join("sortformer.onnx"), Some(cfg)).expect("load");
    println!("  load: {} ms", t.elapsed().as_millis());
    asr.set_latency_mode(LatencyMode::Normal);
    let chunk = asr.chunk_audio_samples();
    println!("  chunk: {chunk} samples = {} ms at 16 kHz", ms_of(chunk, 16000));

    let t = Instant::now();
    let one = asr.transcribe_audio_multitalker(pcm).expect("one-shot");
    let one_ms = t.elapsed().as_millis() as u64;
    println!(
        "  ONE-SHOT (whole clip): {one_ms} ms for {audio_ms} ms of audio, RTF {:.2}",
        rtf(one_ms, audio_ms)
    );
    println!("    text: {}", trim(&join(&one)));

    // What stt_parakeet::finish_utterance costs at the endpoint: pad the partial chunk, then two
    // silence chunks. This is pure added latency on the critical path, so measure it separately.
    asr.reset();
    let t = Instant::now();
    for _ in 0..3 {
        let _ = asr.transcribe_chunk(&vec![0.0f32; chunk]);
    }
    let flush_ms = t.elapsed().as_millis() as u64;
    println!(
        "  ENDPOINT FLUSH (1 padded chunk + 2 silence chunks): {flush_ms} ms ({} ms per chunk of work)",
        flush_ms / 3
    );

    let hs = hops(pcm, 16000);
    for gate in [None, Some(GATE_MS)] {
        asr.reset();
        let mut acc = String::new();
        let mut first_text_ms = 0u64;
        let t0 = Instant::now();
        let (mut s, _) = run_paced(&hs, chunk, gate, |frame| {
            let out = asr.transcribe_chunk(frame).unwrap_or_default();
            let delta = join(&out);
            if !delta.is_empty() && first_text_ms == 0 {
                first_text_ms = t0.elapsed().as_millis() as u64;
            }
            acc.push_str(&delta);
            acc.push(' ');
        });
        s.first_text_ms = first_text_ms;
        report(
            match gate {
                None => "OLD unbounded queue",
                Some(_) => "NEW 2 s gate     ",
            },
            &s,
        );
        println!(
            "    RTF {:.2} | first text at {} ms | text: {}",
            rtf(s.model_ms, audio_ms),
            s.first_text_ms,
            trim(&acc)
        );
        if let Some(g) = gate {
            if s.refused.is_empty() {
                println!("    -> capped at {g} ms of waiting audio; nothing was refused, the live text stands alone");
                continue;
            }
            // Exactly what the new overload path does: transcribe ONLY the refused stretch.
            let tail_ms = ms_of(s.refused.len(), 16000);
            asr.reset();
            let t = Instant::now();
            let filled = asr.transcribe_audio_multitalker(&s.refused).unwrap_or_default();
            let fill_ms = t.elapsed().as_millis() as u64;
            println!(
                "    NEW gap fill: {tail_ms} ms of refused audio transcribed in {fill_ms} ms, vs the OLD whole-utterance re-run of {one_ms} ms"
            );
            println!("      refilled text: {}", trim(&join(&filled)));
        }
    }
}

fn bench_catalog(pcm: &[f32], audio_ms: u64, model: &str) {
    let t = Instant::now();
    let m = transcribe_cpp::Model::load(model).expect("load gguf");
    println!("  load: {} ms", t.elapsed().as_millis());
    let caps = m.capabilities().expect("caps");
    println!("  supports_streaming={} ({} languages)", caps.supports_streaming, caps.languages.len());

    let mut padded = pcm.to_vec();
    padded.extend(std::iter::repeat(0.0f32).take(16000)); // the app appends 1 s of silence
    let t = Instant::now();
    let one_shot = {
        let mut session = m.session().expect("session");
        session
            .run(&padded, &RunOptions::default())
            .map(|r| r.text.trim().to_string())
            .unwrap_or_else(|e| format!("<error: {e}>"))
    };
    let one_ms = t.elapsed().as_millis() as u64;
    println!(
        "  ONE-SHOT (whole clip): {one_ms} ms for {audio_ms} ms of audio, RTF {:.2}",
        rtf(one_ms, audio_ms)
    );
    println!("    text: {}", trim(&one_shot));

    if !caps.supports_streaming {
        println!(
            "  NOT STREAMABLE: session.stream() is unavailable for this GGUF, so every utterance is a {one_ms} ms one-shot run — there is no live path to compare"
        );
        return;
    }

    let hs = hops(pcm, 16000);
    for gate in [None, Some(GATE_MS)] {
        let mut session = m.session().expect("session");
        let opts = StreamOptions {
            commit_policy: CommitPolicy::Auto,
            ..Default::default()
        };
        let mut stream = session.stream(&RunOptions::default(), &opts).expect("stream");
        let mut first_text_ms = 0u64;
        let t0 = Instant::now();
        let (mut s, _) = run_paced(&hs, 0, gate, |frame| {
            let _ = stream.feed(frame);
            if first_text_ms == 0 && !stream.text().full.trim().is_empty() {
                first_text_ms = t0.elapsed().as_millis() as u64;
            }
        });
        let t = Instant::now();
        let _ = stream.feed(&vec![0.0f32; 8000]); // the app's endpoint pad
        let fin = stream.finalize();
        let finalize_ms = t.elapsed().as_millis() as u64;
        let text = match fin {
            Ok(_) => stream.text().full.trim().to_string(),
            Err(e) => format!("<finalize error: {e}>"),
        };
        s.first_text_ms = first_text_ms;
        report(
            match gate {
                None => "OLD unbounded queue",
                Some(_) => "NEW 2 s gate     ",
            },
            &s,
        );
        println!(
            "    RTF {:.2} | first text at {} ms | endpoint flush (pad+finalize) {finalize_ms} ms | text: {}",
            rtf(s.model_ms, audio_ms),
            s.first_text_ms,
            trim(&text)
        );
    }

    // The compute lease: is a one-shot run allowed while a live Stream is open?
    let mut session = m.session().expect("session");
    let opts = StreamOptions {
        commit_policy: CommitPolicy::Auto,
        ..Default::default()
    };
    let stream = session.stream(&RunOptions::default(), &opts).expect("open stream");
    let m2 = m.clone();
    let clip: Vec<f32> = pcm.iter().take(16000).copied().collect();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let t = Instant::now();
        let mut s = m2.session().expect("session in thread");
        let r = s.run(&clip, &RunOptions::default());
        let _ = tx.send(match r {
            Ok(x) => format!("completed in {} ms: {}", t.elapsed().as_millis(), trim(&x.text)),
            Err(e) => format!("refused after {} ms: {e}", t.elapsed().as_millis()),
        });
    });
    let verdict = match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(v) => v,
        Err(_) => "BLOCKED >15 s (stream holds the model)".to_string(),
    };
    println!("  LEASE TEST, one-shot while a live Stream is open -> {verdict}");
    drop(stream);
    println!("  (stream dropped; the app's fallback runs one-shot only after this point)");
}
