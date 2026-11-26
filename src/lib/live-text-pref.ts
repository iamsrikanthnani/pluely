// "Show live text while speaking" for offline catalog models. Off by default: a streaming model can
// show words as you speak, but finalising the sentence at the end takes 0.3-1.4 s, versus about 0.1 s
// for a one-shot model. The ONNX Parakeet multitalker engine is always live (that is its purpose).
const KEY = "pluely_live_text_catalog";

export const getLiveTextCatalog = (): boolean => {
  try {
    return localStorage.getItem(KEY) === "true";
  } catch {
    return false;
  }
};

export const setLiveTextCatalog = (on: boolean) => {
  try {
    localStorage.setItem(KEY, String(on));
  } catch {
    /* ignore */
  }
};
