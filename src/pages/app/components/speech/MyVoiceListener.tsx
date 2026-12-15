import { useMicVAD } from "@ricky0123/vad-react";
import { floatArrayToWav } from "@/lib/utils";

/**
 * Listens to your microphone and reports each finished sentence. It renders nothing and only exists
 * while "My voice" is on during capture: unmounting it (muting) stops the microphone completely.
 */
export const MyVoiceListener = ({
  deviceId,
  onUtterance,
  onError,
}: {
  deviceId?: string;
  onUtterance: (audio: Blob) => void;
  onError: (message: string) => void;
}) => {
  useMicVAD({
    userSpeakingThreshold: 0.6,
    startOnLoad: true,
    additionalAudioConstraints: deviceId && deviceId !== "default" ? { deviceId: { exact: deviceId } } : {},
    onSpeechEnd: (audio: Float32Array) => onUtterance(floatArrayToWav(audio, 16000, "wav")),
    onVADMisfire: () => {},
  } as any);
  // Permission or device problems surface through the browser as a rejected getUserMedia; the hook
  // logs them. Give the user a clear hint if the stream never starts.
  if (typeof navigator === "undefined" || !navigator.mediaDevices) {
    onError("Microphone is not available in this window.");
  }
  return null;
};
