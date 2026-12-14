# Pluely (local fork) — Architecture

This document describes **this repository**: the local-first fork of Pluely, where speech-to-text runs on
your machine and the "LLM" is a coding CLI you already have installed.

Two other files are authoritative alongside it:

- `LOCAL_SETUP.md` — how to build and run this fork, and what is verified on real hardware.
- `README.md` — mostly inherited from upstream Pluely v1 (hosted models, paid plans, closed binaries). The
  box at the top of that file marks what does **not** apply here.

When code and prose disagree, the code wins. Anything marked *unverified* below has not been run on
hardware by the author of this document.

---

## 1. Shape of the app

Two halves joined by Tauri commands (JS → Rust) and events (Rust → JS).

```
 macOS CoreAudio process tap / WASAPI / PulseAudio monitor + microphone
                                   │  cpal callback → HeapRb<f32> (128 hops) → async Stream<f32>
                                   ▼
 Rust core (src-tauri/src)
   speaker/            VAD, utterance segmentation, pre-roll, noise gate, normalise, WAV
   queue_gate.rs       audio admission control (milliseconds of audio, not message count)
   stt_parakeet.rs     NVIDIA Parakeet multitalker (ONNX int8) — native streaming + diarization
   stt_catalog.rs      transcribe-cpp models (whisper.cpp family, GGUF) — live + one-shot
   stt_local.rs        shared: WAV decode, resampler to 16 kHz, SpeechFinal, emit_final
   cli_agent.rs        warm Claude Code / Qoder CLI processes, stream-json, cancel, metrics
   db.rs + plugins     SQLite (tauri-plugin-sql); provider secrets are in localStorage, not the keychain
                                   │  events: speech-endpoint · speech-detected · speech-final · stt-live ·
                                   │          stt-partial · stt-overload · stt-error · cli_agent_* 
                                   ▼
 React overlay + dashboard (src)
   hooks/useSystemAudio.ts        the Listen controller (listeners + lifecycle)
   lib/listen-session.ts          the decision logic, pure and unit-tested
   lib/functions/ai-response.function.ts   provider abstraction: CLI dispatch or cURL template + SSE
   lib/functions/cli-agent.function.ts     requestId-filtered CLI stream
   pages/                        overlay (Ask / Listen), dashboard, Dev Space (/ai-speech)
```

Stack: Tauri 2 + Rust (2021) · React 19 + TypeScript 5.8 + Vite 7 + Tailwind 4 + Radix · React Router 7 ·
Streamdown + Shiki for streamed Markdown · `cpal`/`ringbuf`/`hound` for audio · `xcap` for screenshots.

The seam that matters is the **event contract** (§5). Everything above it is timing-critical and lives in
Rust; everything below it is presentation and policy.

---

## 2. Where the time goes

Listen mode, warm path, per utterance (measured on an Apple M2 against two real recordings — a 13.7 s spoken
question and a 40.6 s monologue — replayed at true pace; the same numbers, with how to read them, are in the
[README](../README.md#-measured-latency-apple-m2)):

```
 you stop speaking
   ├─ VAD endpoint .............. ~650 ms  (silence_chunks 28 × 1024 samples)
   ├─ final transcript .......... 1.37 s queued-and-drained + ~0.9 s tail refill  (`native_ms`)
   ├─ request built ............. ~0 ms   (no WAV encode/decode on the live path)
   ├─ first token ............... 0.75–1.39 s warm CLI · 0.46–0.64 s Groq, kept-alive
   └─ streamed answer ........... model-bound
```

≈ **3.0–3.6 s** from the moment you stop speaking to the first word of the answer on a local pipeline with a
warm CLI, ≈ **2.7–2.8 s** with the Groq answer path, against **22–29 s** before this work. The long clip (40.6 s)
refused 3.87 s of audio; recovering it costs 3.49 s now, where re-running the whole utterance cost 48.3–123.1 s.

What the two removed costs were worth, measured: the base64 round trip this replaced cost 180–348 ms to encode,
~250 ms to carry in one event, and 21–34 ms to decode in the page — 1.54–4.6 MB per utterance. On the answer
side, spawning a process per message cost 2.88–5.42 s, pasting the history window into that prompt cost 8.81 s,
and killing a warm process to ask again cost 13.2 s.

The only knobs this app controls are: don't queue behind other work, don't re-send audio that the model
already has, and don't pay a cold start. The rest is the model's. Ask mode (a typed question) has no VAD
or STT stage; a warm CLI slot answers in model time.

---

## 3. The Listen pipeline

Every part of this pipeline exists to answer one question unambiguously: *which utterance is this text
for, and is it still the one worth answering?*

### 3.1 Identity

- `capture_id` — a process-wide counter (`AudioState.capture_id` in `src-tauri/src/lib.rs`), incremented
  on every capture start and returned by `start_system_audio_capture`.
- `utterance_id` — a per-capture counter in the VAD loop. Continuous mode always uses `1`.

Every audio-derived event carries both numbers. The UI keeps a `Set` of live captures, so a capture
started right after "Stop & send" can still receive the previous recording's transcript.

### 3.2 One listener set, one decision module

The listeners are registered **once** for the life of the hook (`useEffect` with no dependencies) and read
current state through refs and `ctlRef`. They used to be torn down and rebuilt whenever the message count
changed, which silently dropped speech events in the gap between unsubscribing and re-subscribing.

`ListenSession` (`src/lib/listen-session.ts`) is the policy: no React, no Tauri, no timers. Given a
finalized transcript it decides — ignore, retain, start an answer, cancel an answer — and tracks what is
owed to the next request. It is pure enough to test 18 ways (§11).

### 3.3 Only speech reaches the model

Audio is tapped from the **speech-start hop** (including the same pre-roll the WAV path keeps) to the
endpoint. Silence and noise never enter the stream, so the model spends its time on words. `tap_live`
feeds both engines; each is a cheap no-op unless it is the live one.

### 3.4 Bounded audio queue

`QueueGate` (`src-tauri/src/queue_gate.rs`, one instance per engine, 2000 ms) counts **milliseconds of
audio**, not messages — hop size and sample rate vary (1024 or 2048 samples, 44.1 or 48 kHz), so a message
count is not a memory bound. `admit()` refuses when the queue already holds 2 s; the capture loop is never
blocked and never waits for a slow model. An empty queue always admits, so one oversized batch cannot wedge
the gate. Refusals set a sticky overload flag and a counter.

Moonshine-tiny streams at roughly 0.9× real time, i.e. it *will* fall behind indefinitely without this.

### 3.5 Endpoint: flush in order, or hand over audio

At each endpoint, `finish_utterance` (`src-tauri/src/speaker/commands.rs`) does, in this order:

1. emit `speech-endpoint` — the UI can show "processing" before any text exists;
2. normalise the samples;
3. `stt_parakeet::try_flush(…)` — if that engine is live, queue the flush **on the same worker channel,
   directly behind this utterance's audio**, and stop;
4. else `stt_catalog::try_flush(…)` — same;
5. else emit `speech-detected` with the WAV for one-shot transcription.

Because the flush rides the same queue as the audio, ordering is exact: an utterance is finalized only
after all of its own chunks and before any of the next one's. No audio crosses the IPC boundary on the
live path; the UI gets text, never base64.

### 3.6 Overload: keep the refused tail, refill it at the endpoint

Audio the gate refuses is not discarded: it accumulates in `Refused` (bounded at 30 s, the upstream cap on
one utterance) and is handed to the flush for that utterance. The stream's own text is incomplete by
construction, so the tail closes the gap:

- **Parakeet**: the stream is *not* ended. The worker pads the partial chunk, adds two silence chunks to flush
  decoder lag, and takes the live text; then it re-transcribes **only the refused stretch** and appends it,
  emitting `source: "merged"`. That clip runs unlabeled on purpose — the diarizer restarts, so its speaker ids
  would not line up with the stream's, and a wrong "Speaker 2:" is worse than none. Only then are `pending`,
  `utterance` and `reset()` cleared, so the next utterance starts clean. One-shot mic clips keep using the
  separate `ONESHOT` session so they neither wait on nor disturb the stream.
- **Catalog**: a transcribe-cpp `Stream` holds the model's compute lease for its whole lifetime, so the worker
  finalizes the stream (silence, `finalize()`), **keeps its text**, and drops it before any one-shot work. Only
  after `drop(stream)` is the refused tail run on the session, and the two texts are joined as
  `source: "merged"`.

When nothing was refused, `speech-final` carries `source: "live"` and no second pass happens at all.

This replaced re-running the whole utterance, which cost more than the backlog it was fixing: measured on a
40.6 s clip that refused 3.87 s of audio, the tail refill took **3.49 s** while the whole-utterance one-shot
re-run took **48.3–123.1 s** depending on machine load ([README: measured latency](../README.md#-measured-latency-apple-m2)).

`stt-overload` increments a counter shown in the latency line, so a model that is too slow is visible rather
than mysterious.

### 3.7 Newest wins, nothing is lost

`ListenSession.accept()` for each finalized transcript:

| situation | decision |
| --- | --- |
| capture not current, or this `(capture, utterance)` already seen | ignore entirely |
| empty / whitespace text | accepted, no effect (silence, noise) |
| older than the newest accepted transcript | **retained**, may not start an answer |
| newest | start an answer; cancel the one still running |

An older transcript that arrives late is *carried*: the next request is prefixed with
`(Earlier, the other side also said: "…")`. A slow model, not a fast talker, is the usual reason — and the
carried design is what keeps that from losing words.

One-shot transcriptions are serialised per capture (`sttChainRef`), so the ordering barrier holds for the
non-streaming path too, where completion order is otherwise network order.

### 3.8 Cancellation is a state transition, not a deletion

An answer is marked in flight with the lines it consumed (`startAnswer`). When it ends:

- **completed** → consumed; carried context is cleared, "My voice" lines are consumed;
- **cancelled or failed** → its text goes back into `carried`, in utterance order, and the "My voice"
  lines that were handed to it are restored (`myVoiceInFlightRef`), ahead of anything newer.

An answer that finishes after being replaced cannot settle shared state — only the still-current answer may
(`inFlightKey()` guard), so a late chunk of an obsolete answer never mixes into the new one.

"My voice" lines are cleared only when the answer that used them completes; a cancelled answer does not
eat your own context.

### 3.9 The CLI session stays in step with the app's history

`cli_agent.rs` keeps warm processes and a `transcript` mirror of what the app's saved history contains.
A cancelled turn is deliberately **not** recorded in either place: the model still remembers it, but the
app never saved it, so adding it would fail the "same conversation" test and cost a `/clear` (~0.4 s) plus
a context re-send on the critical path of the next reply.

That test is a **tail match** — the app's window (last `HISTORY_WINDOW = 5` exchanges) must be the tail of
what the process remembers — so a longer process memory than the app's window still hits the fast path.
Cancelling stops the turn with the CLI's `interrupt` control request (~30 ms) and drains the rest in the
background rather than killing the process, which would cost a 3–30 s cold start.

### 3.10 Measuring across two clocks

Rust and JavaScript clocks are not comparable, so no code subtracts one from the other. Latency is two
durations, added:

- `native_ms` — endpoint → final text, measured entirely in Rust (`SpeechFinal`);
- JS — final text → first token and → answer done.

The UI reports "after you stopped: text · first word · answer done", all three anchored to the moment you
stopped speaking.

---

## 4. Speech engines

| engine | file | streaming | notes |
| --- | --- | --- | --- |
| Parakeet multitalker (ONNX int8) + Nemotron-3 sortformer | `stt_parakeet.rs` | yes, native | ~1.1 GB into `<app_data>/models/parakeet-multitalker/`; per-speaker deltas as `stt-partial`; `LatencyMode::Normal`; separate one-shot session for mic clips |
| Catalog models via transcribe-cpp (whisper.cpp family, GGUF) | `stt_catalog.rs` | only for models that support it | metal on macOS; downloads verified by SHA-256; live text is opt-in (`getLiveTextCatalog()`) and off when "My voice" is on, because finalising a streamed sentence is slower than one-shot |
| Remote HTTP providers | `src/lib/functions/stt.function.ts` | no | one-shot `speech-detected` → WAV → provider, 30 s timeout |

Live is started only when the selected provider can stream and its model is present; otherwise the
pipeline transparently stays on the one-shot path. `local_parakeet_stream_feed` remains for manual/dev
feeding; the Listen path does not use it.

---

## 5. Event and command contract

Events (Rust → JS):

| event | payload | meaning |
| --- | --- | --- |
| `speech-start` | – | VAD began an utterance |
| `speech-endpoint` | `capture_id, utterance_id` | you stopped speaking; live flush is queued |
| `speech-detected` | `capture_id, utterance_id, wav_b64` | no live engine: transcribe this WAV one-shot |
| `speech-final` | `capture_id, utterance_id, text, native_ms, source, error` | finalized utterance (`live` \| `merged` \| `oneshot`) |
| `stt-live` | `text` | flicker-free snapshot from a catalog stream |
| `stt-partial` | `[{speaker, text}]` | per-speaker deltas from Parakeet |
| `stt-overload` | `capture_id, utterance_id, engine, dropped_ms, truncated` | audio was refused; that stretch is refilled at the endpoint (`source: "merged"`) |
| `stt-error` | `string` | stream-level failure |
| `speech-discarded` | `string` | too short to count; live buffers dropped for it |
| `cli_agent_chunk` / `cli_agent_complete` | `request_id, …` | streamed answer, filtered by request id |
| `cli_agent_metrics` | reused, spawn_ms, ttft_ms, total_ms, … | warm-slot telemetry |

Commands (JS → Rust) for the Listen path: `start_system_audio_capture` (returns `capture_id`),
`stop_system_audio_capture`, `manual_stop_continuous`, `update_vad_config`,
`stt_catalog_stream_start` / `_stop`, `local_parakeet_stream_start` / `_stop`,
`local_parakeet_transcribe`, `stt_catalog_transcribe`, `cli_agent_warm` / `_cancel` / `_stop` / `_state`.

The JS-side listeners are registered once and dispatch through `ctlRef`, which is rebuilt every render so
they always see current state without ever being re-subscribed.

---

## 6. VAD defaults

`VadConfig` (`src-tauri/src/speaker/commands.rs`): hop 1024 samples, RMS 0.012 / peak 0.035 to call a hop
speech, 7 speech hops (~0.16 s) before an utterance counts, 28 silence hops (~0.65 s) to end it, 12 hops of
pre-roll (~0.27 s), noise gate 0.003, max recording 180 s, and a **30 s per-utterance cap** that force-cuts
and mints a new `utterance_id` if speech continues. Under newest-wins that cancels the answer to the first
half; the first half's text is retained as context, not lost.

---

## 7. LLM layer

Three global warm slots (`SLOTS` in `cli_agent.rs`) hold one persistent process each; a request holds its
slot for its whole stream, so two Listen answers cannot interleave in one process. Idle slots are killed
after 15 min, and a session is recycled after `MAX_TURNS = 60`. HTTP providers go through the cURL-template
path in `ai-response.function.ts` (SSE parsing per vendor). Only the last `MAX_CONTEXT_EXCHANGES = 5`
exchanges are sent anywhere, JS and Rust alike.

Scheduling across slots, and speculative answers, are deliberately **not** in this stage (§12).

---

## 8. Persistence and secrets

`tauri-plugin-sql` on `sqlite:pluely.db` with versioned migrations: conversations, messages, and the
screens/files the overlay attaches. Provider configuration lives in `localStorage`. Saves are debounced
(`CONVERSATION_SAVE_DEBOUNCE_MS = 500`).

**API keys are not in the keychain.** `tauri-plugin-keychain` is initialised in `src-tauri/src/lib.rs:56` and
never called; the provider variables — including `api_key` — are stored with the rest of the selection in
`localStorage`, which on macOS is a plain SQLite file under
`~/Library/WebKit/<bundle-id>/WebsiteData/.../LocalStorage/localstorage.sqlite3`, readable by anything running
as the user (verified on this machine: the configured Groq key was recovered from that file without a prompt).
Not encrypted at rest, not scoped to the app, and it survives an uninstall of the app data dir unless that
directory is removed.

### 8.1 Known debt (deferred)

- **Move provider keys into the keychain** (or at least encrypt them with a per-install key) and overwrite the
  existing `localStorage` entries, so a configured key is not readable as a bystander of the user account.
  Small, self-contained, and worth doing before this build reaches anyone else's machine.
- `updateConversation` (`src/lib/database/chat-history.action.ts`) selects every message, deletes all rows
  for the conversation, and re-inserts one row at a time — a full rewrite per save, on a 500 ms debounce, and
  *not* wrapped in a transaction despite the comment. Correct today, quadratic as meetings grow. Stage 3.

---

## 9. Concurrency map

| thread / task | owns | blocking rules |
| --- | --- | --- |
| cpal audio callback | ring buffer writes | never allocates, never blocks |
| capture task (`tokio::spawn`) | VAD, endpointing, taps | refuses audio past the 2 s gate instead of waiting |
| Parakeet tap worker (std thread) | `SESSION`, resampler, chunking | receives on an unbounded channel whose *audio* is bounded by the gate |
| Catalog live worker (std thread) | `Session` + `Stream` (borrow pair) | same; finalizes and drops the stream before the tail refill |
| `spawn_blocking` | one-shot transcription, model load | serialised by design |
| `drain_in_background` | interrupted CLI turns | keeps the warm process alive |
| tokio tasks per request | CLI slots under `slot(agent, vision).lock_owned()` | one answer per slot |

---

## 10. Error handling

| failure | behaviour |
| --- | --- |
| model too slow (queue saturated) | audio refused → `stt-overload` → the refused stretch is kept → at the endpoint the live text is flushed, that stretch is re-transcribed and appended (`source: "merged"`) → counter surfaced in the UI. Parakeet's stream continues; Catalog finalizes and drops it first, releasing the compute lease |
| stream finalize error | `speech-final` with `error` set; UI shows `Speech-to-text: …`; capture continues |
| live engine not runnable (model missing / not streamable) | `startLive` catches and stays one-shot; nothing else changes |
| one-shot STT fails or exceeds 30 s | the timeout's timer is cleared (no stray rejection); error shown; the next utterance proceeds normally |
| answer aborted (superseded, stopped, new capture) | its chunks are dropped before they reach the UI, its text is carried into the next request, its "My voice" lines are restored, nothing is saved |
| provider error mid-answer | shown as an error, treated like a cancellation for carry-over purposes |
| stale/late events from an old capture | ignored at every entry point (`isCurrent`, `accept`) |
| duplicate delivery of one utterance | deduplicated by `(capture_id, utterance_id)` |
| CLI process dies mid-stream | slot is dropped and reported; the next request starts a fresh process (cold) |
| CLI stops responding | 180 s per-line timeout, stderr included in the message, slot discarded |
| audio permission lost mid-capture | captured as `stt-error` / capture stop; macOS drop counters warn at 25 and terminate at 50 consecutive ring-buffer drops |
| WAV encode failure | `audio-encoding-error`; the utterance is skipped, the session is not |

The invariant behind all of these: **a failure never stalls the capture loop and never silently loses
words** — the text is either answered, carried, or reported.

---

## 11. Testing

What exists:

- `npm test` → `tests/listen-session.test.ts` — 18 node:test cases covering every row of §3.7 and §3.8.
  `tests/` is in the tsconfig `include`, so `npm run build` type-checks the suite along with the app.
- `src-tauri/src/queue_gate.rs` — 13 Rust unit tests: the audio-time bound and its sample-rate dependence,
  refusal/recovery, sticky-then-clearing overload flag, drop counting, oversized-message safety, no
  underflow, a concurrent producer/consumer consistency check, and four for the refused-tail buffer (kept in
  order at the captured rate, truncation reported, reset on take, cleared when moot). Run with
  `cargo test --lib` in `src-tauri` (needs a Rust toolchain on `PATH`).
- `npm run test:flow` → `tests/frontend-flow/` — the real React hook against a faked Tauri backend in Chrome:
  ordering, cancellation, carry-over, stale-capture handling.
- `npm run test:native` → `tests/native-listen/` — the two live workers compiled against the real models with
  Tauri's mock runtime: one utterance, back-to-back without bleed, forced overload (bounded queue, then the
  refused tail refilled and the text still complete), discarded noise, and "not live". macOS only, generates
  its clips with `say`, and downloads one 50 MB model on first run.
- Type/build gate: `npm run build` (`tsc && vite build`).

Last run on this branch: **13/13 Rust tests pass** (`cargo test --lib`; the whole `pluely` lib compiles),
**18/18 JS tests pass**, **15/15 frontend flow checks pass** (7 scenarios), `npm run build` clean (3m 23s).

What is *not* covered: a real microphone and real room audio. `tests/native-listen/` exercises the workers
against real models and synthetic `say` clips — including the overload ordering of §3.5–3.6 and the
compute-lease release — but the end-to-end path through `capture.rs`, a live device, and the overlay has still
never been run on hardware by an automated test. `LOCAL_SETUP.md`'s status line stands: **live capture end to
end is unverified on hardware.** The catalog worker's stream path is additionally unverified with the GGUF model
installed on this machine, which reports `supports_streaming=false`; a streamable catalog model (moonshine-tiny)
is needed to exercise it.

Manual scenarios to run before releasing a Listen change:

1. Two questions back to back, answering faster than you speak → both answered, newest wins.
2. Two questions back to back with a slow model → overload counter rises, text still complete.
3. Continuous mode: Stop & send, then immediately start again → the first recording's transcript still lands.
4. Cancel mid-answer by speaking again → partial answer discarded, its words folded into the next one.
5. "My voice" on, cancel an answer → your lines come back rather than vanishing.
6. One utterance longer than 30 s → force-cut, both halves retained.
7. Kill the CLI process mid-answer → error shown, next answer cold-starts, no wedge.
8. Parakeet live + a Parakeet mic one-shot at once → both complete, neither waits on the other.

---

## 12. Deliberately deferred

Staged, each its own design → plan → implementation cycle, in this order:

1. **This stage (done in code, unverified on hardware)** — the Listen foundation above, plus the measured
   numbers in §2 and the README.
2. **CLI scheduling** — queue-aware dispatch across the three slots, plus metrics that separate queueing from
   model time. Partially in place: three persistent slots, `interrupt` instead of kill, and per-reply
   `spawn_ms` / `ttft_ms` / `total_ms` on `cli_agent_metrics`. What is missing is deciding *which* slot is busy
   when two utterances land close together.
3. **Persistence** — append-only transactional writes for messages instead of whole-conversation rewrites.
4. **Rendering** — chunk batching, isolation of the streaming subtree, lazy routes.
5. **Speculative answers** — the measurement that gated this stage now exists and points at the transcript, not
   the model: on a short turn the answer's first word takes 0.75–1.4 s while the text finishes 1.37–2.8 s after
   you stop speaking. Starting an answer from the live partial text would hide most of that drain; it also
   risks answering a question that the finished transcript turns out not to be.

Explicitly out of scope here, and the reason: speculative answering, CLI scheduling and rendering changes
all sit *behind* the transcript, so measuring them before this foundation is honest work would be guesswork.

---

## 13. Small known rough edges

- **Levels differ between the two paths.** The live stream is fed noise-gated hops at whatever level the
  device produced, while the one-shot path is fed `normalize_audio_level(samples, 0.1)`. So on quiet system
  audio the streamed text can be worse than the one-shot text for the same words — and the refilled stretch of
  an overload utterance inherits that, since it is re-transcribed from the raw samples the stream was fed, not
  from normalised ones.
  Worth measuring against real hardware; if quiet sources lose accuracy live, the fix is a gain tracked and
  smoothed across hops — normalising each hop separately would pump the level and hurt more than it helps.
- `src/pages/app/components/completion/Input.tsx` sorts `conversationHistory` in place during render
  (mutating React state); harmless today, a real bug waiting for a memo.
- The main window runs with `csp: null` in `tauri.conf.json`.
- Concurrency in `useSystemAudio` is per-hook-instance; the overlay and the dashboard page each own a
  session, which is intended but means state is not shared across windows.
