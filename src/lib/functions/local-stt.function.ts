import { invoke } from "@tauri-apps/api/core";
import { blobToBase64 } from "./common.function";

export const LOCAL_WHISPER_ID = "local-whisper";
export const LOCAL_PARAKEET_ID = "local-parakeet";

export const isLocalSttProvider = (id?: string) =>
  id === LOCAL_WHISPER_ID || id === LOCAL_PARAKEET_ID;

/**
 * Decode any browser-supported audio (webm/ogg/wav) to 16 kHz mono 16-bit WAV.
 * The Rust side only needs to parse WAV.
 */
export async function toWav16kMono(audio: Blob): Promise<Blob> {
  const arrayBuffer = await audio.arrayBuffer();
  const ctx = new AudioContext();
  let decoded: AudioBuffer;
  try {
    decoded = await ctx.decodeAudioData(arrayBuffer.slice(0));
  } finally {
    ctx.close();
  }

  const length = Math.ceil(decoded.duration * 16000);
  const offline = new OfflineAudioContext(1, length, 16000);
  const src = offline.createBufferSource();
  src.buffer = decoded; // offline context downmixes + resamples
  src.connect(offline.destination);
  src.start();
  const rendered = await offline.startRendering();
  const samples = rendered.getChannelData(0);

  const buffer = new ArrayBuffer(44 + samples.length * 2);
  const view = new DataView(buffer);
  const str = (o: number, s: string) =>
    [...s].forEach((c, i) => view.setUint8(o + i, c.charCodeAt(0)));
  str(0, "RIFF");
  view.setUint32(4, 36 + samples.length * 2, true);
  str(8, "WAVE");
  str(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, 16000, true);
  view.setUint32(28, 32000, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  str(36, "data");
  view.setUint32(40, samples.length * 2, true);
  let off = 44;
  for (let i = 0; i < samples.length; i++, off += 2) {
    const s = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(off, s < 0 ? s * 0x8000 : s * 0x7fff, true);
  }
  return new Blob([buffer], { type: "audio/wav" });
}

const downloading = new Set<string>();

/** Fully local transcription. Returns text, or a short status/error string (same contract as fetchSTT). */
export async function fetchLocalSTT(
  providerId: string,
  variables: Record<string, string>,
  audio: Blob
): Promise<string> {
  try {
    const vars = Object.fromEntries(
      Object.entries(variables || {}).map(([k, v]) => [k.toUpperCase(), v])
    );

    if (providerId === LOCAL_PARAKEET_ID) {
      const status = await invoke<{ downloaded: boolean }>(
        "local_parakeet_model_status"
      );
      if (!status.downloaded) {
        if (!downloading.has("parakeet")) {
          downloading.add("parakeet");
          invoke("local_parakeet_download_models")
            .catch((e) => console.error("Parakeet download failed:", e))
            .finally(() => downloading.delete("parakeet"));
        }
        return "Downloading Parakeet models (~1.1 GB)... try again when finished.";
      }
      const wav = await toWav16kMono(audio);
      return await invoke<string>("local_parakeet_transcribe", {
        audioBase64: await blobToBase64(wav),
        labelSpeakers: vars.SPEAKER_LABELS === "true",
      });
    }

    const model = (vars.MODEL || "base.en").trim();
    const status = await invoke<{ downloaded: boolean }>(
      "local_stt_model_status",
      { model }
    );
    if (!status.downloaded) {
      if (!downloading.has(model)) {
        downloading.add(model);
        invoke("local_stt_download_model", { model })
          .catch((e) => console.error("Model download failed:", e))
          .finally(() => downloading.delete(model));
      }
      return `Downloading Whisper model "${model}"... try again in a moment.`;
    }

    const wav = await toWav16kMono(audio);
    return await invoke<string>("local_stt_transcribe", {
      audioBase64: await blobToBase64(wav),
      model,
      language: vars.LANGUAGE || null,
    });
  } catch (error) {
    return `Local STT Error: ${
      error instanceof Error ? error.message : String(error)
    }`;
  }
}
