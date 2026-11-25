import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export interface SpeakerText {
  speaker: number;
  text: string;
}

const f32ToBase64 = (samples: Float32Array): string => {
  const bytes = new Uint8Array(samples.buffer, samples.byteOffset, samples.byteLength);
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(bin);
};

/**
 * Live transcription with the local Parakeet multitalker model.
 * Push 16 kHz mono Float32 audio via `feed`; `partial` updates per speaker as text arrives.
 * (Assumes a little-endian host, which holds for all Pluely targets.)
 */
export function useLocalStreamingStt() {
  const [partial, setPartial] = useState<Record<number, string>>({});
  const [isStreaming, setIsStreaming] = useState(false);
  const unlisten = useRef<null | (() => void)>(null);

  useEffect(() => () => unlisten.current?.(), []);

  const start = useCallback(async () => {
    setPartial({});
    unlisten.current?.();
    unlisten.current = await listen<SpeakerText[]>("stt-partial", (e) => {
      setPartial((prev) => {
        const next = { ...prev };
        for (const d of e.payload) next[d.speaker] = (next[d.speaker] ?? "") + d.text;
        return next;
      });
    });
    await invoke("local_parakeet_stream_start");
    setIsStreaming(true);
  }, []);

  const feed = useCallback(
    (samples: Float32Array) =>
      invoke("local_parakeet_stream_feed", { pcmBase64: f32ToBase64(samples) }),
    []
  );

  const stop = useCallback(async (labelSpeakers = true) => {
    const text = await invoke<string>("local_parakeet_stream_stop", { labelSpeakers });
    unlisten.current?.();
    unlisten.current = null;
    setIsStreaming(false);
    return text;
  }, []);

  return { partial, isStreaming, start, feed, stop };
}
