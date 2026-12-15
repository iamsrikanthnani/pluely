// End-to-end tests of the live speech workers (real models, real code, mock Tauri runtime).
#![allow(dead_code)]
mod queue_gate;
mod stt_catalog;
mod stt_local;
mod stt_parakeet;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Listener, Manager};

type H = tauri::AppHandle<tauri::test::MockRuntime>;

#[derive(Clone)]
struct Engine {
    name: &'static str,
    tap: fn(&[f32], u32),
    flush: fn(&H, u64, u64, Instant) -> bool,
    discard: fn(),
}

fn wav(p: &str) -> Vec<f32> {
    let mut r = hound::WavReader::open(p).unwrap();
    assert_eq!(r.spec().sample_rate, 44100);
    r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().map(String::from).collect()
}
/// share of the expected words found in what was heard
fn overlap(expected: &str, got: &str) -> f32 {
    let g = words(got);
    let e = words(expected);
    e.iter().filter(|w| g.contains(w)).count() as f32 / e.len() as f32
}

async fn feed(eng: &Engine, pcm: &[f32], realtime: bool) {
    for hop in pcm.chunks(1024) {
        (eng.tap)(hop, 44100);
        if realtime {
            tokio::time::sleep(Duration::from_micros(1024 * 1_000_000 / 44100)).await;
        }
    }
}

#[derive(Clone, Debug)]
struct Fin { utt: u64, cap: u64, text: String, source: String, native_ms: u64, error: Option<String> }

async fn wait_for(finals: &Arc<Mutex<Vec<Fin>>>, utt: u64, secs: u64) -> Option<Fin> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if let Some(f) = finals.lock().unwrap().iter().find(|f| f.utt == utt).cloned() { return Some(f); }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

macro_rules! check {
    ($pass:expr, $name:expr, $detail:expr) => {{
        let ok = $pass;
        println!("  {} {}  {}", if ok { "PASS" } else { "FAIL" }, $name, $detail);
        if !ok { unsafe { FAILS += 1; } }
    }};
}
static mut FAILS: u32 = 0;

const A_TXT: &str = "Hello this is a test of the local transcription system the quick brown fox jumps over the lazy dog";
const B_TXT: &str = "Please schedule the meeting for Tuesday at three in the afternoon";

#[tokio::main]
async fn main() {
    let which = std::env::args().nth(1).expect("catalog|parakeet");
    let dir = std::env::args().nth(2).expect("test dir");
    let app = tauri::test::mock_builder().build(tauri::test::mock_context(tauri::test::noop_assets())).unwrap();
    let h: H = app.handle().clone();
    let data = h.path().app_data_dir().unwrap();
    std::fs::create_dir_all(data.join("models/catalog/moonshine-streaming-tiny")).unwrap();
    let gguf = "moonshine-streaming-tiny-Q8_0.gguf";
    let dst = data.join("models/catalog/moonshine-streaming-tiny").join(gguf);
    if !dst.exists() { std::fs::copy(format!("{dir}/{gguf}"), &dst).unwrap(); }
    let pk = data.join("models/parakeet-multitalker");
    if !pk.exists() {
        let real = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Application Support/com.pluely.localdev/models/parakeet-multitalker");
        std::os::unix::fs::symlink(real, &pk).unwrap();
    }

    let finals: Arc<Mutex<Vec<Fin>>> = Arc::new(Mutex::new(vec![]));
    let overloads = Arc::new(Mutex::new(0u32));
    let f2 = finals.clone();
    h.listen("speech-final", move |e| {
        let v: serde_json::Value = serde_json::from_str(e.payload()).unwrap();
        f2.lock().unwrap().push(Fin { utt: v["utterance_id"].as_u64().unwrap(), cap: v["capture_id"].as_u64().unwrap(), text: v["text"].as_str().unwrap().to_string(), source: v["source"].as_str().unwrap().to_string(), native_ms: v["native_ms"].as_u64().unwrap(), error: v["error"].as_str().map(String::from) });
    });
    let o2 = overloads.clone();
    h.listen("stt-overload", move |_| { *o2.lock().unwrap() += 1; });

    let eng = if which == "catalog" {
        stt_catalog::stt_catalog_stream_start(h.clone(), "moonshine-streaming-tiny".into(), "Q8_0".into()).await.unwrap();
        Engine { name: "catalog (Moonshine tiny)", tap: stt_catalog::tap_audio, flush: stt_catalog::try_flush, discard: stt_catalog::discard }
    } else {
        stt_parakeet::local_parakeet_stream_start(h.clone(), Some(false)).await.unwrap();
        Engine { name: "parakeet (ONNX multitalker)", tap: stt_parakeet::tap_audio, flush: stt_parakeet::try_flush, discard: stt_parakeet::discard }
    };
    let a = wav(&format!("{dir}/a44.wav"));
    let b = wav(&format!("{dir}/b44.wav"));
    println!("== {} ==", eng.name);

    // T1: one normal utterance
    println!("T1 one utterance, real-time audio");
    feed(&eng, &a, true).await;
    let t_end = Instant::now();
    let queued = (eng.flush)(&h, 7, 1, t_end);
    let f1 = wait_for(&finals, 1, 20).await;
    check!(queued, "flush is accepted while the stream is live", "");
    let f1t = f1.clone().map(|f| f.text).unwrap_or_default();
    check!(f1.is_some() && overlap(A_TXT, &f1t) >= 0.8, "final text matches what was said", format!("{:?}", f1t));
    check!(f1.as_ref().map(|f| f.cap == 7 && f.source == "live").unwrap_or(false), "carries capture id 7, source live", "");
    if let Some(f) = &f1 { println!("       endpoint -> final transcript: {} ms (native clock)", f.native_ms); }

    // T2: back to back, nothing may leak across the boundary
    println!("T2 two utterances back to back (no bleed, in order)");
    feed(&eng, &a, true).await;
    (eng.flush)(&h, 7, 2, Instant::now());
    feed(&eng, &b, true).await; // starts immediately, before utterance 2's flush has been processed
    (eng.flush)(&h, 7, 3, Instant::now());
    let (f2, f3) = (wait_for(&finals, 2, 20).await, wait_for(&finals, 3, 20).await);
    let (t2, t3) = (f2.clone().map(|f| f.text).unwrap_or_default(), f3.clone().map(|f| f.text).unwrap_or_default());
    check!(overlap(A_TXT, &t2) >= 0.8, "utterance 2 is the first sentence", format!("{:?}", t2));
    check!(overlap(B_TXT, &t3) >= 0.8, "utterance 3 is the second sentence", format!("{:?}", t3));
    check!(!words(&t2).contains(&"tuesday".to_string()), "no words from the NEXT utterance leaked into 2", "");
    check!(!words(&t3).contains(&"fox".to_string()) && !words(&t3).contains(&"hello".to_string()), "no words from the PREVIOUS utterance leaked into 3", "");
    let order: Vec<u64> = finals.lock().unwrap().iter().map(|f| f.utt).collect();
    check!(order == vec![1, 2, 3], "finals arrive in utterance order", format!("{:?}", order));

    // T3: overload (audio far faster than real time): bounded queue, then a tail refill at the endpoint
    println!("T3 overload: audio arrives much faster than the model can follow");
    let before = *overloads.lock().unwrap();
    let t0 = Instant::now();
    feed(&eng, &a, false).await; // no pacing: 6 s of audio in a few ms
    let fed_in = t0.elapsed();
    (eng.flush)(&h, 7, 4, Instant::now());
    let f4 = wait_for(&finals, 4, 30).await;
    let t4 = f4.clone().map(|f| f.text).unwrap_or_default();
    check!(fed_in < Duration::from_millis(500), "the capture side never blocked", format!("fed 6 s of audio in {:?}", fed_in));
    check!(*overloads.lock().unwrap() > before, "an overload signal was emitted", "");
    check!(f4.as_ref().map(|f| f.source == "merged").unwrap_or(false), "the refused stretch was refilled onto the live text (source merged)", "");
    check!(overlap(A_TXT, &t4) >= 0.8, "the refilled text is COMPLETE despite the dropped audio", format!("{:?}", t4));
    feed(&eng, &b, true).await;
    (eng.flush)(&h, 7, 5, Instant::now());
    let f5 = wait_for(&finals, 5, 20).await;
    let t5 = f5.clone().map(|f| f.text).unwrap_or_default();
    check!(overlap(B_TXT, &t5) >= 0.8 && f5.as_ref().map(|f| f.source == "live").unwrap_or(false), "the next utterance is back on the live path", format!("{:?}", t5));

    // T4: discarded noise must not leak into the next utterance
    println!("T4 a discarded (too short) segment does not leak into the next utterance");
    feed(&eng, &a[..44100], true).await; // 1 s of 'hello this is a ...'
    (eng.discard)();
    feed(&eng, &b, true).await;
    (eng.flush)(&h, 7, 6, Instant::now());
    let f6 = wait_for(&finals, 6, 20).await;
    let t6 = f6.clone().map(|f| f.text).unwrap_or_default();
    check!(overlap(B_TXT, &t6) >= 0.8, "next utterance text is right", format!("{:?}", t6));
    check!(!words(&t6).contains(&"hello".to_string()), "nothing from the discarded segment leaked in", "");

    // T5: not live -> the caller must fall back to the one-shot path
    println!("T5 after stopping, flush declines (caller uses the one-shot path)");
    if which == "catalog" { stt_catalog::stt_catalog_stream_stop(); } else { let _ = stt_parakeet::local_parakeet_stream_stop(h.clone(), Some(false)).await; }
    tokio::time::sleep(Duration::from_millis(200)).await;
    check!(!(eng.flush)(&h, 7, 7, Instant::now()), "flush returns false when no stream is live", "");
    (eng.tap)(&a[..1024], 44100); // must be a harmless no-op

    let fails = unsafe { FAILS };
    println!("\n{} : {}", eng.name, if fails == 0 { "ALL PASSED".to_string() } else { format!("{fails} FAILED") });
    if which == "catalog" { stt_catalog::shutdown(); }
    std::process::exit(if fails == 0 { 0 } else { 1 });
}
