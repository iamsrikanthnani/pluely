//! Admission control for the live speech-to-text audio queues.
//!
//! The capture loop must never block or let a slow speech model fall further and further behind.
//! The bound is measured in MILLISECONDS OF AUDIO (not message count: messages differ in size and
//! devices run at 44.1 or 48 kHz). When the queue holds too much audio, new audio is refused and the
//! utterance is flagged; the refused hops go to [`Refused`] so the engine can re-transcribe just that
//! stretch at the endpoint rather than the whole utterance.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

pub struct QueueGate {
    queued_ms: AtomicU64,
    overloaded: AtomicBool,
    dropped: AtomicU64,
    max_ms: u64,
}

impl QueueGate {
    pub const fn new(max_ms: u64) -> Self {
        QueueGate {
            queued_ms: AtomicU64::new(0),
            overloaded: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
            max_ms,
        }
    }

    /// Try to queue `samples` of audio at `sample_rate`. `Some(ms)` = admitted (pass `ms` to
    /// `release` once the consumer has taken it); `None` = refused (and the overload flag is set).
    /// An empty queue always admits, so one oversized message can never wedge the gate.
    pub fn admit(&self, samples: usize, sample_rate: u32) -> Option<u64> {
        let ms = (samples as u64 * 1000) / sample_rate.max(1) as u64;
        let mut cur = self.queued_ms.load(Ordering::Acquire);
        loop {
            if cur != 0 && cur + ms > self.max_ms {
                self.overloaded.store(true, Ordering::Release);
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            match self.queued_ms.compare_exchange_weak(cur, cur + ms, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(ms),
                Err(actual) => cur = actual,
            }
        }
    }

    /// The consumer took `ms` of audio off the queue.
    pub fn release(&self, ms: u64) {
        #[allow(deprecated)]
        let _ = self
            .queued_ms
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| Some(v.saturating_sub(ms)));
    }

    /// Whether audio was refused since the last call; clears the flag. Call at an utterance's end.
    pub fn take_overload(&self) -> bool {
        self.overloaded.swap(false, Ordering::AcqRel)
    }

    /// Fresh start (new stream): empty queue, no overload.
    pub fn reset(&self) {
        self.queued_ms.store(0, Ordering::Release);
        self.overloaded.store(false, Ordering::Release);
    }

    #[allow(dead_code)] // used by the tests
    pub fn queued_ms(&self) -> u64 {
        self.queued_ms.load(Ordering::Acquire)
    }

    #[allow(dead_code)] // used by the tests
    pub fn dropped_total(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Audio a [`QueueGate`] refused, kept in arrival order so an engine can re-transcribe just the missing
/// stretch at the endpoint instead of the whole utterance. Re-running an entire utterance one-shot costs
/// about as much as listening to it, so the tail has to be bounded: once `max_ms` of refused audio is
/// kept, further refusals are lost for real and `truncated` says so.
pub struct Refused {
    kept: Mutex<Vec<f32>>,
    rate: AtomicU32,
    truncated: AtomicBool,
    max_ms: u64,
}

/// What [`Refused::take`] hands back.
pub struct RefusedTail {
    pub samples: Vec<f32>,
    /// The device rate `samples` were captured at (0 when there are none).
    pub sample_rate: u32,
    /// The gate refused more audio than this buffer could hold.
    pub truncated: bool,
}

impl Refused {
    pub const fn new(max_ms: u64) -> Self {
        Refused {
            kept: Mutex::new(Vec::new()),
            rate: AtomicU32::new(0),
            truncated: AtomicBool::new(false),
            max_ms,
        }
    }

    /// Hand the capture loop's rejected hop here. Bounded, so it can never grow with how far behind
    /// the model falls.
    pub fn push(&self, samples: &[f32], sample_rate: u32) {
        let Ok(mut kept) = self.kept.lock() else { return };
        if kept.is_empty() {
            self.rate.store(sample_rate.max(1), Ordering::Relaxed);
        }
        let rate = self.rate.load(Ordering::Relaxed).max(1) as u64;
        if (kept.len() as u64 * 1000) / rate >= self.max_ms {
            self.truncated.store(true, Ordering::Relaxed);
            return;
        }
        kept.extend_from_slice(samples);
    }

    /// The kept audio (empty when nothing was refused) and a fresh buffer for the next utterance.
    pub fn take(&self) -> RefusedTail {
        let samples = self
            .kept
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        let sample_rate = self.rate.swap(0, Ordering::Relaxed);
        let truncated = self.truncated.swap(false, Ordering::Relaxed);
        RefusedTail { samples, sample_rate, truncated }
    }

    /// Nothing to recover: an utterance was discarded or a stream restarted.
    pub fn clear(&self) {
        let _ = self.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    // 1024 samples at 44.1 kHz is about 23 ms
    const HOP: usize = 1024;

    #[test]
    fn admits_until_the_audio_bound_then_refuses() {
        let g = QueueGate::new(100);
        let mut admitted = 0;
        while g.admit(HOP, 44100).is_some() {
            admitted += 1;
            assert!(admitted < 100, "must refuse eventually");
        }
        assert_eq!(admitted, 4, "4 x 23 ms = 92 ms fits in 100 ms, a 5th (115 ms) does not");
        assert!(g.queued_ms() <= 100);
    }

    #[test]
    fn bound_is_in_audio_time_so_sample_rate_matters() {
        let a = QueueGate::new(100);
        let b = QueueGate::new(100);
        let n44 = std::iter::from_fn(|| a.admit(HOP, 44100)).count();
        let n16 = std::iter::from_fn(|| b.admit(HOP, 16000)).count();
        assert!(n44 > n16, "same sample count is more audio at a low rate: {n44} vs {n16}");
    }

    #[test]
    fn release_makes_room_again() {
        let g = QueueGate::new(100);
        let ms: Vec<u64> = std::iter::from_fn(|| g.admit(HOP, 44100)).collect();
        assert!(g.admit(HOP, 44100).is_none());
        g.release(ms[0]);
        assert!(g.admit(HOP, 44100).is_some(), "room after the consumer caught up");
    }

    #[test]
    fn overload_flag_is_sticky_until_taken_then_clears() {
        let g = QueueGate::new(50);
        while g.admit(HOP, 44100).is_some() {}
        assert!(g.take_overload(), "a refusal sets the flag");
        assert!(!g.take_overload(), "taking clears it");
        assert!(g.admit(HOP, 44100).is_none());
        assert!(g.take_overload(), "a new refusal sets it again");
    }

    #[test]
    fn refusals_are_counted() {
        let g = QueueGate::new(50);
        while g.admit(HOP, 44100).is_some() {}
        for _ in 0..5 {
            let _ = g.admit(HOP, 44100);
        }
        assert!(g.dropped_total() >= 6);
    }

    #[test]
    fn empty_queue_always_admits_even_an_oversized_message() {
        let g = QueueGate::new(10);
        assert!(g.admit(HOP * 40, 44100).is_some(), "~900 ms into a 10 ms gate when empty");
        assert!(g.admit(1, 44100).is_none(), "but then it is full");
    }

    #[test]
    fn reset_empties_the_queue_and_the_flag() {
        let g = QueueGate::new(50);
        while g.admit(HOP, 44100).is_some() {}
        g.reset();
        assert_eq!(g.queued_ms(), 0);
        assert!(!g.take_overload());
        assert!(g.admit(HOP, 44100).is_some());
    }

    #[test]
    fn release_never_underflows() {
        let g = QueueGate::new(100);
        g.release(500);
        assert_eq!(g.queued_ms(), 0);
    }

    #[test]
    fn concurrent_producer_and_consumer_stay_consistent() {
        static G: QueueGate = QueueGate::new(200);
        G.reset();
        let (tx, rx) = std::sync::mpsc::channel::<u64>();
        let admitted = Arc::new(AtomicU64::new(0));
        let a2 = admitted.clone();
        let producer = std::thread::spawn(move || {
            for _ in 0..5000 {
                if let Some(ms) = G.admit(HOP, 44100) {
                    a2.fetch_add(1, Ordering::Relaxed);
                    tx.send(ms).unwrap();
                }
            }
        });
        let consumer = std::thread::spawn(move || {
            let mut taken = 0u64;
            while let Ok(ms) = rx.recv() {
                G.release(ms);
                taken += 1;
            }
            taken
        });
        producer.join().unwrap();
        let taken = consumer.join().unwrap();
        assert_eq!(taken, admitted.load(Ordering::Relaxed), "everything admitted is consumed once");
        assert_eq!(G.queued_ms(), 0, "queue drains to zero: no leaked or double-counted audio");
    }

    #[test]
    fn refused_hops_are_kept_in_order_at_the_captured_rate() {
        let g = QueueGate::new(50);
        let r = Refused::new(30_000);
        let mut admitted = 0;
        while g.admit(HOP, 44100).is_some() {
            admitted += 1;
        }
        assert!(admitted > 0, "the gate is not empty by construction");
        for _ in 0..3 {
            r.push(&[1.0f32; HOP], 44100);
        }
        let tail = r.take();
        assert_eq!(tail.samples.len(), HOP * 3, "every refused hop is kept");
        assert_eq!(tail.sample_rate, 44100);
        assert!(!tail.truncated);
        assert_eq!(tail.samples[0], 1.0, "arrival order, not reverse");
    }

    #[test]
    fn refusing_more_than_the_buffer_holds_reports_it_as_truncated() {
        // 200 ms of kept audio; a hop is ~23 ms at 44.1 kHz, so ~9 fit and the rest are lost.
        let r = Refused::new(200);
        for _ in 0..40 {
            r.push(&[1.0f32; HOP], 44100);
        }
        let tail = r.take();
        let kept_ms = tail.samples.len() as u64 * 1000 / 44100;
        assert!((190..=240).contains(&kept_ms), "bounded near the cap, got {kept_ms} ms");
        assert!(tail.truncated, "the caller must be told audio was really lost");
    }

    #[test]
    fn taking_resets_so_the_next_utterance_starts_clean() {
        let r = Refused::new(30_000);
        r.push(&[1.0f32; HOP], 48000);
        assert_eq!(r.take().sample_rate, 48000);
        assert!(r.take().samples.is_empty(), "nothing carried over from the previous utterance");
        r.push(&[2.0f32; HOP], 16000);
        let again = r.take();
        assert_eq!((again.samples.len(), again.sample_rate), (HOP, 16000), "rate follows the new utterance");
    }

    #[test]
    fn clear_discards_a_tail_that_no_longer_needs_recovering() {
        let r = Refused::new(30_000);
        r.push(&[1.0f32; HOP], 44100);
        r.clear();
        assert!(r.take().samples.is_empty());
    }
}
