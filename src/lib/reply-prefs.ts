// Keeping and recalling the last AI reply. Everything here runs only AFTER a reply has finished
// streaming (a few bytes into localStorage), so it adds nothing to the time before the first word.
const KEEP_KEY = "pluely_keep_reply_on_stop";
const LAST_KEY = "pluely_last_reply";

export interface SavedReply {
  transcription: string;
  response: string;
  at: number;
}

/** Whether the last reply stays on screen after you stop capturing. Default: yes. */
export const getKeepReplyOnStop = (): boolean => {
  try {
    return localStorage.getItem(KEEP_KEY) !== "false";
  } catch {
    return true;
  }
};

export const setKeepReplyOnStop = (on: boolean) => {
  try {
    localStorage.setItem(KEEP_KEY, String(on));
  } catch {
    /* ignore */
  }
};

export const saveLastReply = (r: SavedReply) => {
  try {
    localStorage.setItem(LAST_KEY, JSON.stringify(r));
  } catch {
    /* ignore */
  }
};

export const loadLastReply = (): SavedReply | null => {
  try {
    const raw = localStorage.getItem(LAST_KEY);
    if (!raw) return null;
    const v = JSON.parse(raw);
    return typeof v?.response === "string" && v.response ? (v as SavedReply) : null;
  } catch {
    return null;
  }
};
