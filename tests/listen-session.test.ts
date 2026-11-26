import { test } from "node:test";
import assert from "node:assert/strict";
import { ListenSession, withEarlierContext } from "../src/lib/listen-session.ts";
import type { Final } from "../src/lib/listen-session.ts";

const fin = (captureId: number, utteranceId: number, text: string, source: Final["source"] = "live"): Final => ({ captureId, utteranceId, text, source });
const ids = (s: ListenSession) => s.transcripts().map((t) => `${t.captureId}.${t.utteranceId}`);

test("a transcript for an unknown or older capture is ignored", () => {
  const s = new ListenSession();
  s.begin(5);
  assert.equal(s.accept(fin(4, 1, "old")).accepted, false, "older capture");
  assert.equal(s.accept(fin(9, 1, "future")).accepted, false, "never started");
  assert.equal(s.accept(fin(5, 1, "mine")).accepted, true);
});

test("nothing is accepted before begin or after end", () => {
  const s = new ListenSession();
  assert.equal(s.accept(fin(1, 1, "x")).accepted, false, "before begin");
  s.begin(1);
  s.end();
  assert.equal(s.accept(fin(1, 1, "x")).accepted, false, "after end");
});

test("a new capture invalidates everything from the previous one", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "first"));
  s.begin(2); // fresh start (not continuous mode)
  assert.equal(s.accept(fin(1, 2, "late event from capture 1")).accepted, false);
  assert.equal(s.accept(fin(2, 1, "ok")).start, true);
});

test("continuous mode: the previous capture can still finish while the next one starts", () => {
  const s = new ListenSession();
  s.begin(1);
  s.begin(2, true); // keepPrevious
  assert.equal(s.accept(fin(1, 1, "recording one")).accepted, true, "previous capture's result still lands");
  assert.equal(s.accept(fin(2, 1, "recording two")).accepted, true);
  assert.deepEqual(ids(s), ["1.1", "2.1"]);
});

test("a duplicate delivery of the same utterance is ignored", () => {
  const s = new ListenSession();
  s.begin(1);
  assert.equal(s.accept(fin(1, 1, "hello")).accepted, true);
  assert.equal(s.accept(fin(1, 1, "hello")).accepted, false);
});

test("the newest utterance starts an answer; nothing is running so nothing is cancelled", () => {
  const s = new ListenSession();
  s.begin(1);
  const d = s.accept(fin(1, 1, "  What is a closure?  "));
  assert.deepEqual([d.start, d.cancelInFlight, d.text], [true, false, "What is a closure?"]);
});

test("a newer utterance cancels the answer that is still running", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "question one"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "question one");
  const d = s.accept(fin(1, 2, "question two"));
  assert.deepEqual([d.start, d.cancelInFlight], [true, true]);
});

test("a transcript that finishes late (after a newer one) may NOT start an answer", () => {
  const s = new ListenSession();
  s.begin(1);
  assert.equal(s.accept(fin(1, 2, "second, finished first")).start, true);
  const late = s.accept(fin(1, 1, "first, finished late", "oneshot"));
  assert.deepEqual([late.accepted, late.start, late.cancelInFlight], [true, false, false]);
  assert.deepEqual(ids(s), ["1.1", "1.2"], "retained in utterance order, not arrival order");
});

test("a late transcript is carried as context into the next request, not lost", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 2, "second"));
  s.startAnswer({ captureId: 1, utteranceId: 2 }, "second");
  s.accept(fin(1, 1, "first, late"));
  s.answerDone({ captureId: 1, utteranceId: 2 });
  s.accept(fin(1, 3, "third"));
  assert.deepEqual(s.startAnswer({ captureId: 1, utteranceId: 3 }, "third"), ["first, late"]);
});

test("a cancelled answer's words are carried into the next request, in order", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "tell me about your last project"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "tell me about your last project");
  const d = s.accept(fin(1, 2, "and how big was the team"));
  assert.equal(d.cancelInFlight, true);
  s.answerCancelled({ captureId: 1, utteranceId: 1 }); // the caller cancels the old answer first
  const earlier = s.startAnswer({ captureId: 1, utteranceId: 2 }, "and how big was the team");
  assert.deepEqual(earlier, ["tell me about your last project"]);
});

test("cancelling twice in a row keeps every unanswered line, once, in order", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "one"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "one");
  s.accept(fin(1, 2, "two"));
  s.answerCancelled({ captureId: 1, utteranceId: 1 });
  s.startAnswer({ captureId: 1, utteranceId: 2 }, "two");
  s.accept(fin(1, 3, "three"));
  s.answerCancelled({ captureId: 1, utteranceId: 2 });
  assert.deepEqual(s.startAnswer({ captureId: 1, utteranceId: 3 }, "three"), ["one", "two"]);
});

test("a completed answer consumes its context: the next request starts clean", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "one"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "one");
  s.answerDone({ captureId: 1, utteranceId: 1 });
  s.accept(fin(1, 2, "two"));
  assert.deepEqual(s.startAnswer({ captureId: 1, utteranceId: 2 }, "two"), []);
});

test("answerCancelled for an answer that is no longer in flight does nothing (late duplicate call)", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "one"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "one");
  s.answerCancelled({ captureId: 1, utteranceId: 1 });
  s.answerCancelled({ captureId: 1, utteranceId: 1 }); // second call from the aborted promise finishing later
  s.accept(fin(1, 2, "two"));
  assert.deepEqual(s.startAnswer({ captureId: 1, utteranceId: 2 }, "two"), ["one"], "not duplicated");
});

test("an answer that completes after being replaced does not clear the new answer's state", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "one"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "one");
  s.accept(fin(1, 2, "two"));
  s.answerCancelled({ captureId: 1, utteranceId: 1 });
  s.startAnswer({ captureId: 1, utteranceId: 2 }, "two");
  s.answerDone({ captureId: 1, utteranceId: 1 }); // stale completion of answer 1
  assert.equal(s.isAnswering(), true, "answer 2 is still in flight");
  assert.deepEqual(s.inFlightKey(), { captureId: 1, utteranceId: 2 });
});

test("empty or whitespace transcripts neither start nor cancel anything", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "real question"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "real question");
  const d = s.accept(fin(1, 2, "   "));
  assert.deepEqual([d.accepted, d.start, d.cancelInFlight], [true, false, false]);
  assert.equal(s.isAnswering(), true);
});

test("utterance numbers restart per capture: ordering is by (capture, utterance)", () => {
  const s = new ListenSession();
  s.begin(1);
  s.begin(2, true);
  s.accept(fin(2, 1, "new capture, utterance 1"));
  const old = s.accept(fin(1, 5, "old capture, utterance 5"));
  assert.equal(old.start, false, "capture 1 is older than capture 2 even though 5 > 1");
});

test("end() drops carried context and the running answer", () => {
  const s = new ListenSession();
  s.begin(1);
  s.accept(fin(1, 1, "one"));
  s.startAnswer({ captureId: 1, utteranceId: 1 }, "one");
  s.answerCancelled({ captureId: 1, utteranceId: 1 });
  s.end();
  s.begin(2);
  s.accept(fin(2, 1, "fresh"));
  assert.deepEqual(s.startAnswer({ captureId: 2, utteranceId: 1 }, "fresh"), []);
});

test("withEarlierContext puts earlier lines before the new text", () => {
  assert.equal(withEarlierContext([], "Q"), "Q");
  assert.equal(withEarlierContext(["a", "b"], "Q"), '(Earlier, the other side also said: "a" "b")\nQ');
});
