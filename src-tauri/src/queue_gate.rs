//! Admission control for the live speech-to-text audio queues.
//!
//! The capture loop must never block or let a slow speech model fall further and further behind.
//! The bound is measured in MILLISECONDS OF AUDIO (not message count: messages differ in size and
//! devices run at 44.1 or 48 kHz). When the queue holds too much audio, new audio is refused and the
//! utterance is flagged, so it can be transcribed one-shot from the captured samples instead.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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

    pub fn queued_ms(&self) -> u64 {
        self.queued_ms.load(Ordering::Acquire)
    }

    pub fn dropped_total(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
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
}
