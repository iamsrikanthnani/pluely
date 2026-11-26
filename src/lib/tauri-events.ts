import { listen, EventCallback } from "@tauri-apps/api/event";

/**
 * Race-safe Tauri event subscription for React effects. `listen()` resolves asynchronously, so a
 * cleanup that runs before it resolves would otherwise leak the listener (duplicate handling:
 * double transcription, double replies). Returns a synchronous unsubscribe.
 */
export function subscribe<T>(event: string, handler: EventCallback<T>): () => void {
  let disposed = false;
  let off: (() => void) | undefined;
  listen<T>(event, handler)
    .then((f) => {
      if (disposed) f();
      else off = f;
    })
    .catch((e) => console.error(`Failed to listen to ${event}:`, e));
  return () => {
    disposed = true;
    off?.();
  };
}
