// The decision logic of Auto-detect, free of React and Tauri so it can be tested on its own.
//
// Native code numbers every capture and every utterance inside it. This class decides, for each finished
// transcript: is it stale (older capture)? may it start an AI answer? must it cancel an answer that is
// still running? And what has to be carried into the next request so no speech is ever lost.

export interface Final {
  captureId: number;
  utteranceId: number;
  text: string;
  /** "live" (the stream's own text), "merged" (live text plus a refill of dropped audio), or a one-shot run */
  source: "live" | "merged" | "oneshot";
  /** end of speech -> this text, in ms (native clock for live, JS clock for one-shot) */
  ms?: number;
  error?: string | null;
}

export interface Decision {
  /** false: belongs to an older/unknown capture or was already seen; ignore it entirely */
  accepted: boolean;
  /** trimmed text */
  text: string;
  /** this transcript is the newest and may start an answer */
  start: boolean;
  /** an older answer is still running and is now obsolete */
  cancelInFlight: boolean;
}

type Line = { key: [number, number]; text: string };

const after = (a: [number, number], b: [number, number]) => a[0] > b[0] || (a[0] === b[0] && a[1] > b[1]);
const byKey = (x: Line, y: Line) => (after(x.key, y.key) ? 1 : after(y.key, x.key) ? -1 : 0);

export class ListenSession {
  /** captures whose events we still accept (continuous mode can finish one while the next starts) */
  private captures = new Set<number>();
  private newest: [number, number] = [0, 0];
  private seen = new Set<string>();
  private finals: Line[] = [];
  private carried: Line[] = [];
  private inFlight: { key: [number, number]; text: string; earlier: Line[] } | null = null;

  /** Start accepting a capture. `keepPrevious` keeps the previous capture's events valid (continuous mode). */
  begin(captureId: number, keepPrevious = false) {
    if (!keepPrevious) this.reset();
    else if (this.captures.size > 1) {
      // keep only the most recent capture besides the new one
      const keep = Math.max(...this.captures);
      this.captures = new Set([keep]);
    }
    this.captures.add(captureId);
  }

  /** Capture stopped: nothing from it may start an answer any more. */
  end() {
    this.reset();
  }

  private reset() {
    this.captures = new Set();
    this.newest = [0, 0];
    this.seen = new Set();
    this.finals = [];
    this.carried = [];
    this.inFlight = null;
  }

  isCurrent(captureId: number) {
    return this.captures.has(captureId);
  }

  /** Every finalized transcript of this session, in utterance order. */
  transcripts(): { captureId: number; utteranceId: number; text: string }[] {
    return [...this.finals].sort(byKey).map((l) => ({ captureId: l.key[0], utteranceId: l.key[1], text: l.text }));
  }

  accept(f: Final): Decision {
    const text = (f.text ?? "").trim();
    const none: Decision = { accepted: false, text, start: false, cancelInFlight: false };
    if (!this.captures.has(f.captureId)) return none;
    const id = `${f.captureId}:${f.utteranceId}`;
    if (this.seen.has(id)) return none;
    this.seen.add(id);
    if (!text) return { accepted: true, text, start: false, cancelInFlight: false }; // silence/noise: no effect

    const key: [number, number] = [f.captureId, f.utteranceId];
    this.finals.push({ key, text });
    if (after(this.newest, key)) {
      // finished late, after a newer utterance: its words still count, as context for the next request
      this.carried.push({ key, text });
      return { accepted: true, text, start: false, cancelInFlight: false };
    }
    this.newest = key;
    return { accepted: true, text, start: true, cancelInFlight: this.inFlight !== null };
  }

  /** Mark an answer as started; returns the earlier, still unanswered lines to put before `text`. */
  startAnswer(f: { captureId: number; utteranceId: number }, text: string): string[] {
    const earlier = [...this.carried].sort(byKey);
    this.carried = [];
    this.inFlight = { key: [f.captureId, f.utteranceId], text, earlier };
    return earlier.map((l) => l.text);
  }

  /** The answer finished: what it used is consumed. */
  answerDone(f: { captureId: number; utteranceId: number }) {
    if (this.inFlight && this.inFlight.key[0] === f.captureId && this.inFlight.key[1] === f.utteranceId) {
      this.inFlight = null;
    }
  }

  /** The answer was cancelled or failed: put everything it used back, so the next request includes it. */
  answerCancelled(f: { captureId: number; utteranceId: number }) {
    const cur = this.inFlight;
    if (!cur || cur.key[0] !== f.captureId || cur.key[1] !== f.utteranceId) return; // already handled
    this.carried = [...cur.earlier, { key: cur.key, text: cur.text }, ...this.carried].sort(byKey);
    this.inFlight = null;
  }

  isAnswering() {
    return this.inFlight !== null;
  }

  inFlightKey(): { captureId: number; utteranceId: number } | null {
    return this.inFlight ? { captureId: this.inFlight.key[0], utteranceId: this.inFlight.key[1] } : null;
  }
}

/** Earlier unanswered lines, placed before what was just said. */
export const withEarlierContext = (earlier: string[], text: string): string =>
  earlier.length === 0 ? text : `(Earlier, the other side also said: ${earlier.map((l) => `"${l}"`).join(" ")})\n${text}`;
