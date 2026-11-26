// "My voice": include your own microphone in Auto-detect as CONTEXT for the AI. Your lines never
// trigger a reply (only the Mac's audio does); they ride along inside the next reply's request.
const KEY = "pluely_my_voice";

export const getMyVoice = (): boolean => {
  try {
    return localStorage.getItem(KEY) === "true";
  } catch {
    return false;
  }
};

export const setMyVoicePref = (on: boolean) => {
  try {
    localStorage.setItem(KEY, String(on));
  } catch {
    /* ignore */
  }
};

const words = (s: string) =>
  s
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s]/gu, " ")
    .split(/\s+/)
    .filter(Boolean);

/**
 * True when `mic` is just the Mac's own sound coming back through the microphone (speakers instead
 * of headphones): most of its words appear in something the Mac side just said. Very short lines
 * ("yes", "okay") are never treated as echo.
 */
export const isEcho = (mic: string, macSide: string[]): boolean => {
  const a = words(mic);
  if (a.length < 3) return false;
  const A = new Set(a);
  return macSide.some((other) => {
    const B = new Set(words(other));
    if (B.size === 0) return false;
    let hit = 0;
    A.forEach((w) => {
      if (B.has(w)) hit++;
    });
    return hit / A.size >= 0.7;
  });
};

/** Prefix that hands your recent lines to the AI as context, ahead of what the other side said. */
export const withMyVoiceContext = (lines: string[], macText: string): string =>
  lines.length === 0
    ? macText
    : `(For context, the user said: ${lines.map((l) => `"${l}"`).join(" ")})\n${macText}`;
