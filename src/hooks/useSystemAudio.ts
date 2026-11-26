import { useEffect, useState, useCallback, useRef } from "react";
import { useWindowResize, useGlobalShortcuts } from ".";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useApp } from "@/contexts";
import { fetchSTT, fetchAIResponse } from "@/lib/functions";
import { LOCAL_MODELS_ID, LOCAL_PARAKEET_ID } from "@/lib/functions/local-stt.function";
import { cliAgentForProvider, modelVar, warmCliAgent } from "@/lib/functions/cli-agent.function";
import { buildEnhancedSystemPrompt } from "@/lib/functions/ai-response.function";
import { subscribe } from "@/lib/tauri-events";
import { getLiveTextCatalog } from "@/lib/live-text-pref";
import { getMyVoice, setMyVoicePref, isEcho, withMyVoiceContext } from "@/lib/my-voice";
import {
  getKeepReplyOnStop,
  setKeepReplyOnStop as persistKeepReplyOnStop,
  saveLastReply,
  loadLastReply,
  SavedReply,
} from "@/lib/reply-prefs";
import {
  DEFAULT_QUICK_ACTIONS,
  DEFAULT_SYSTEM_PROMPT,
  STORAGE_KEYS,
} from "@/config";
import {
  safeLocalStorage,
  shouldUsePluelyAPI,
  generateConversationTitle,
  saveConversation,
  CONVERSATION_SAVE_DEBOUNCE_MS,
  generateConversationId,
  generateMessageId,
} from "@/lib";
import { Message } from "@/types/completion";

// VAD Configuration interface matching Rust
export interface VadConfig {
  enabled: boolean;
  hop_size: number;
  sensitivity_rms: number;
  peak_threshold: number;
  silence_chunks: number;
  min_speech_chunks: number;
  pre_speech_chunks: number;
  noise_gate_threshold: number;
  max_recording_duration_secs: number;
}

// OPTIMIZED VAD defaults - matches backend exactly for perfect performance
const DEFAULT_VAD_CONFIG: VadConfig = {
  enabled: true,
  hop_size: 1024,
  sensitivity_rms: 0.012, // Much less sensitive - only real speech
  peak_threshold: 0.035, // Higher threshold - filters clicks/noise
  silence_chunks: 28, // ~0.65s of required silence (was ~1.0s: lower = faster replies, may split long pauses)
  min_speech_chunks: 7, // ~0.16s - captures short answers
  pre_speech_chunks: 12, // ~0.27s - enough to catch word start
  noise_gate_threshold: 0.003, // Stronger noise filtering
  max_recording_duration_secs: 180, // 3 minutes default
};

// Chat message interface (reusing from useCompletion)
interface ChatMessage {
  id: string;
  role: "user" | "assistant" | "system";
  content: string;
  timestamp: number;
}

// Conversation interface (reusing from useCompletion)
export interface ChatConversation {
  id: string;
  title: string;
  messages: ChatMessage[];
  createdAt: number;
  updatedAt: number;
}

export type useSystemAudioType = ReturnType<typeof useSystemAudio>;

export function useSystemAudio() {
  const { resizeWindow } = useWindowResize();
  const globalShortcuts = useGlobalShortcuts();
  const [isPopoverOpen, setIsPopoverOpen] = useState(false);
  const [capturing, setCapturing] = useState(false);
  const [isProcessing, setIsProcessing] = useState(false);
  const [isAIProcessing, setIsAIProcessing] = useState(false);
  const [lastTranscription, setLastTranscription] = useState<string>("");
  const [lastAIResponse, setLastAIResponse] = useState<string>("");
  const [error, setError] = useState<string>("");
  const [setupRequired, setSetupRequired] = useState<boolean>(false);
  const [quickActions, setQuickActions] = useState<string[]>([]);
  const [isManagingQuickActions, setIsManagingQuickActions] =
    useState<boolean>(false);
  const [showQuickActions, setShowQuickActions] = useState<boolean>(true);
  const [vadConfig, setVadConfig] = useState<VadConfig>(DEFAULT_VAD_CONFIG);
  const [recordingProgress, setRecordingProgress] = useState<number>(0); // For continuous mode
  const [isContinuousMode, setIsContinuousMode] = useState<boolean>(false);
  const [isRecordingInContinuousMode, setIsRecordingInContinuousMode] =
    useState<boolean>(false);

  const [conversation, setConversation] = useState<ChatConversation>({
    id: "",
    title: "",
    messages: [],
    createdAt: 0,
    updatedAt: 0,
  });

  // Context management states
  const [useSystemPrompt, setUseSystemPrompt] = useState<boolean>(true);
  const [contextContent, setContextContent] = useState<string>("");

  const {
    selectedSttProvider,
    allSttProviders,
    selectedAIProvider,
    allAiProviders,
    systemPrompt,
    selectedAudioDevices,
  } = useApp();
  const abortControllerRef = useRef<AbortController | null>(null);
  const saveTimeoutRef = useRef<NodeJS.Timeout | null>(null);
  const isSavingRef = useRef<boolean>(false);
  const scrollAreaRef = useRef<HTMLDivElement>(null);

  // Load context settings and VAD config from localStorage on mount
  useEffect(() => {
    const savedContext = safeLocalStorage.getItem(
      STORAGE_KEYS.SYSTEM_AUDIO_CONTEXT
    );
    if (savedContext) {
      try {
        const parsed = JSON.parse(savedContext);
        setUseSystemPrompt(parsed.useSystemPrompt ?? true);
        setContextContent(parsed.contextContent ?? "");
      } catch (error) {
        console.error("Failed to load system audio context:", error);
      }
    }

    // Load VAD config
    const savedVadConfig = safeLocalStorage.getItem("vad_config");
    if (savedVadConfig) {
      try {
        const parsed = JSON.parse(savedVadConfig);
        setVadConfig(parsed);
      } catch (error) {
        console.error("Failed to load VAD config:", error);
      }
    }
  }, []);

  // Load quick actions from localStorage on mount
  useEffect(() => {
    const savedActions = safeLocalStorage.getItem(
      STORAGE_KEYS.SYSTEM_AUDIO_QUICK_ACTIONS
    );
    if (savedActions) {
      try {
        const parsed = JSON.parse(savedActions);
        setQuickActions(parsed);
      } catch (error) {
        console.error("Failed to load quick actions:", error);
        setQuickActions(DEFAULT_QUICK_ACTIONS);
      }
    } else {
      setQuickActions(DEFAULT_QUICK_ACTIONS);
    }
  }, []);

  // Live local Parakeet streaming (VAD mode only): partial text shown while speaking
  const [liveTranscript, setLiveTranscript] = useState("");
  // Per-reply timing shown in the window: speech-to-text, first word of the answer, whole answer.
  const [latency, setLatency] = useState<{ stt_ms: number | null; first_ms: number | null; total_ms: number } | null>(null);
  const sttMsRef = useRef<number | null>(null);
  // Keep the last reply on screen after stopping (user setting) and recall it with a shortcut.
  const [keepReplyOnStop, setKeepReplyOnStopState] = useState<boolean>(getKeepReplyOnStop());
  const keepReplyRef = useRef(keepReplyOnStop);
  const lastReplyRef = useRef<SavedReply | null>(loadLastReply());
  const setKeepReplyOnStop = useCallback((on: boolean) => {
    keepReplyRef.current = on;
    setKeepReplyOnStopState(on);
    persistKeepReplyOnStop(on);
  }, []);

  // "My voice": your microphone as context during Auto-detect. It never triggers a reply.
  const [myVoice, setMyVoiceState] = useState<boolean>(getMyVoice());
  const myVoiceRef = useRef(myVoice);
  const [myVoiceLines, setMyVoiceLines] = useState<{ id: string; text: string; at: number }[]>([]);
  const myVoiceLinesRef = useRef<{ id: string; text: string; at: number }[]>([]);
  const [myVoiceNote, setMyVoiceNote] = useState("");
  const recentMacRef = useRef<{ text: string; at: number }[]>([]); // what the Mac side said lately (echo check)
  const setMyVoice = useCallback((on: boolean) => {
    myVoiceRef.current = on;
    setMyVoiceState(on);
    setMyVoicePref(on);
    if (!on) setMyVoiceNote("");
  }, []);
  const toggleMyVoice = useCallback(() => setMyVoice(!myVoiceRef.current), [setMyVoice]);

  /** Your recent lines, minus any that are only the Mac's sound leaking into the mic; clears them. */
  const takeMyVoiceContext = useCallback((): string[] => {
    const now = Date.now();
    const mac = recentMacRef.current.map((r) => r.text);
    const keep = myVoiceLinesRef.current.filter((l) => now - l.at < 120000 && !isEcho(l.text, mac));
    myVoiceLinesRef.current = [];
    setMyVoiceLines([]);
    return keep.map((l) => l.text);
  }, []);

  // Which live engine runs for the current capture: ONNX Parakeet, a streaming catalog model, or none.
  const liveKindRef = useRef<"parakeet" | "catalog" | null>(null);
  const isLocalParakeet = selectedSttProvider.provider === LOCAL_PARAKEET_ID;

  /** Start live STT when the selected speech provider can stream; otherwise stay in one-shot mode. */
  const startLive = useCallback(async () => {
    liveKindRef.current = null;
    setLiveTranscript("");
    try {
      if (isLocalParakeet) {
        const status = await invoke<{ downloaded: boolean }>("local_parakeet_model_status");
        if (status.downloaded) {
          await invoke("local_parakeet_stream_start");
          liveKindRef.current = "parakeet";
        }
        // Not downloaded: the one-shot path triggers the download and reports progress.
      } else if (selectedSttProvider.provider === LOCAL_MODELS_ID) {
        const v = selectedSttProvider.variables ?? {};
        const [id, quant] = (v.MODEL ?? v.model ?? "").split("|");
        // Live text is opt-in: finalising a streamed sentence is slower than one-shot transcription.
        if (id && quant && getLiveTextCatalog() && !myVoiceRef.current) {
          await invoke("stt_catalog_stream_start", { id, quant });
          liveKindRef.current = "catalog";
        }
      }
    } catch {
      // Model cannot stream (or is not downloaded): per-utterance one-shot transcription.
      liveKindRef.current = null;
    }
  }, [isLocalParakeet, selectedSttProvider]);

  const stopLive = useCallback(async () => {
    const kind = liveKindRef.current;
    liveKindRef.current = null;
    if (kind === "parakeet") await invoke("local_parakeet_stream_stop", { labelSpeakers: false }).catch(() => {});
    if (kind === "catalog") await invoke("stt_catalog_stream_stop").catch(() => {});
  }, []);

  /** Warm the CLI brain with the exact prompt system-audio replies will use (no-op for HTTP providers). */
  const warmBrain = useCallback(() => {
    const agent = cliAgentForProvider(selectedAIProvider.provider);
    if (!agent) return;
    const prompt = useSystemPrompt ? systemPrompt || DEFAULT_SYSTEM_PROMPT : contextContent || DEFAULT_SYSTEM_PROMPT;
    warmCliAgent(agent, modelVar(selectedAIProvider.variables), buildEnhancedSystemPrompt(prompt));
  }, [selectedAIProvider, useSystemPrompt, systemPrompt, contextContent]);

  useEffect(() => {
    const offs = [
      // ONNX Parakeet: per-speaker text deltas
      subscribe<{ speaker: number; text: string }[]>("stt-partial", (e) =>
        setLiveTranscript((prev) => prev + e.payload.map((d) => d.text).join(""))
      ),
      // catalog streaming models: full flicker-free snapshot
      subscribe<{ text: string }>("stt-live", (e) => setLiveTranscript(e.payload.text)),
      subscribe<string>("stt-error", (e) => setError(`Live transcription: ${e.payload}`)),
    ];
    return () => offs.forEach((off) => off());
  }, []);

  // Handle continuous recording progress events AND error events
  useEffect(() => {
    let progressUnlisten: (() => void) | undefined;
    let startUnlisten: (() => void) | undefined;
    let stopUnlisten: (() => void) | undefined;
    let errorUnlisten: (() => void) | undefined;
    let discardedUnlisten: (() => void) | undefined;

    const setupContinuousListeners = async () => {
      try {
        // Progress updates (every second)
        progressUnlisten = await listen("recording-progress", (event) => {
          const seconds = event.payload as number;
          setRecordingProgress(seconds);
        });

        // Recording started
        startUnlisten = await listen("continuous-recording-start", () => {
          setRecordingProgress(0);
          setIsRecordingInContinuousMode(true);
        });

        // Recording stopped
        stopUnlisten = await listen("continuous-recording-stopped", () => {
          setRecordingProgress(0);
          setIsRecordingInContinuousMode(false);
        });

        // Audio encoding errors
        errorUnlisten = await listen("audio-encoding-error", (event) => {
          const errorMsg = event.payload as string;
          console.error("Audio encoding error:", errorMsg);
          setError(`Failed to process audio: ${errorMsg}`);
          setIsProcessing(false);
          setIsAIProcessing(false);
          setIsRecordingInContinuousMode(false);
        });

        // Speech discarded (too short)
        discardedUnlisten = await listen("speech-discarded", (event) => {
          const reason = event.payload as string;
          console.log("Speech discarded:", reason);
          // Don't show error - this is expected behavior
        });
      } catch (err) {
        console.error("Failed to setup continuous recording listeners:", err);
      }
    };

    setupContinuousListeners();

    return () => {
      if (progressUnlisten) progressUnlisten();
      if (startUnlisten) startUnlisten();
      if (stopUnlisten) stopUnlisten();
      if (errorUnlisten) errorUnlisten();
      if (discardedUnlisten) discardedUnlisten();
    };
  }, []);

  // Handle single speech detection event (both VAD and continuous modes)
  useEffect(() => {
    let speechUnlisten: (() => void) | undefined;
    // listen() resolves asynchronously; if this effect is cleaned up first, drop the late listener
    // instead of leaking it (a leaked one would transcribe and answer every utterance twice).
    let disposed = false;

    const setupEventListener = async () => {
      try {
        speechUnlisten = await listen("speech-detected", async (event) => {
          try {
            if (!capturing) return;

            const base64Audio = event.payload as string;
            // Convert to blob
            const binaryString = atob(base64Audio);
            const bytes = new Uint8Array(binaryString.length);
            for (let i = 0; i < binaryString.length; i++) {
              bytes[i] = binaryString.charCodeAt(i);
            }
            const audioBlob = new Blob([bytes], { type: "audio/wav" });

            const usePluelyAPI = await shouldUsePluelyAPI();
            if (!selectedSttProvider.provider && !usePluelyAPI) {
              setError("No speech provider selected.");
              return;
            }

            const providerConfig = allSttProviders.find(
              (p) => p.id === selectedSttProvider.provider
            );

            if (!providerConfig && !usePluelyAPI) {
              setError("Speech provider config not found.");
              return;
            }

            setIsProcessing(true);

            const tStt = performance.now();
            // Add timeout wrapper for STT request (30 seconds)
            const sttPromise = liveKindRef.current === "catalog"
              ? invoke<string>("stt_catalog_stream_flush")
              : liveKindRef.current === "parakeet"
              ? invoke<string>("local_parakeet_stream_flush", {
                  labelSpeakers:
                    selectedSttProvider.variables?.SPEAKER_LABELS === "true",
                })
              : fetchSTT({
                  provider: providerConfig,
                  selectedProvider: selectedSttProvider,
                  audio: audioBlob,
                });
            setLiveTranscript("");

            const timeoutPromise = new Promise<string>((_, reject) => {
              setTimeout(
                () => reject(new Error("Speech transcription timed out (30s)")),
                30000
              );
            });

            try {
              const transcription = await Promise.race([
                sttPromise,
                timeoutPromise,
              ]);
              sttMsRef.current = performance.now() - tStt;

              if (transcription.trim()) {
                setLastTranscription(transcription);
                setError("");

                const effectiveSystemPrompt = useSystemPrompt
                  ? systemPrompt || DEFAULT_SYSTEM_PROMPT
                  : contextContent || DEFAULT_SYSTEM_PROMPT;

                // Conversation is stored newest-first; the AI needs oldest-first.
                const previousMessages = [...conversation.messages]
                  .sort((a, b) => a.timestamp - b.timestamp)
                  .map((msg) => ({ role: msg.role, content: msg.content }));

                // Remember what the Mac side said (for the echo check) and hand your recent lines to the AI
                // as context inside this same request: no extra call, so no extra latency.
                const nowMs = Date.now();
                recentMacRef.current = [
                  ...recentMacRef.current.filter((r) => nowMs - r.at < 30000),
                  { text: transcription, at: nowMs },
                ];
                const forAI = withMyVoiceContext(takeMyVoiceContext(), transcription);

                await processWithAI(
                  forAI,
                  effectiveSystemPrompt,
                  previousMessages
                );
              } else {
                setError("Received empty transcription");
              }
            } catch (sttError: any) {
              console.error("STT Error:", sttError);
              setError(sttError.message || "Failed to transcribe audio");
              setIsPopoverOpen(true);
            }
          } catch (err) {
            setError("Failed to process speech");
          } finally {
            setIsProcessing(false);
          }
        });
        if (disposed) speechUnlisten?.();
      } catch (err) {
        setError("Failed to setup speech listener");
      }
    };

    setupEventListener();

    return () => {
      disposed = true;
      if (speechUnlisten) speechUnlisten();
    };
  }, [
    capturing,
    selectedSttProvider,
    allSttProviders,
    conversation.messages.length,
  ]);

  // Context management functions
  const saveContextSettings = useCallback(
    (usePrompt: boolean, content: string) => {
      try {
        const contextSettings = {
          useSystemPrompt: usePrompt,
          contextContent: content,
        };
        safeLocalStorage.setItem(
          STORAGE_KEYS.SYSTEM_AUDIO_CONTEXT,
          JSON.stringify(contextSettings)
        );
      } catch (error) {
        console.error("Failed to save context settings:", error);
      }
    },
    []
  );

  const updateUseSystemPrompt = useCallback(
    (value: boolean) => {
      setUseSystemPrompt(value);
      saveContextSettings(value, contextContent);
    },
    [contextContent, saveContextSettings]
  );

  const updateContextContent = useCallback(
    (content: string) => {
      setContextContent(content);
      saveContextSettings(useSystemPrompt, content);
    },
    [useSystemPrompt, saveContextSettings]
  );

  // Quick actions management
  const saveQuickActions = useCallback((actions: string[]) => {
    try {
      safeLocalStorage.setItem(
        STORAGE_KEYS.SYSTEM_AUDIO_QUICK_ACTIONS,
        JSON.stringify(actions)
      );
    } catch (error) {
      console.error("Failed to save quick actions:", error);
    }
  }, []);

  const addQuickAction = useCallback(
    (action: string) => {
      if (action && !quickActions.includes(action)) {
        const newActions = [...quickActions, action];
        setQuickActions(newActions);
        saveQuickActions(newActions);
      }
    },
    [quickActions, saveQuickActions]
  );

  const removeQuickAction = useCallback(
    (action: string) => {
      const newActions = quickActions.filter((a) => a !== action);
      setQuickActions(newActions);
      saveQuickActions(newActions);
    },
    [quickActions, saveQuickActions]
  );

  const handleQuickActionClick = async (action: string) => {
    setError("");

    const effectiveSystemPrompt = useSystemPrompt
      ? systemPrompt || DEFAULT_SYSTEM_PROMPT
      : contextContent || DEFAULT_SYSTEM_PROMPT;

    // Include the most recent transcription in conversation history if it exists
    let updatedMessages = [...conversation.messages];

    if (lastTranscription && lastTranscription.trim()) {
      const lastMessage = updatedMessages[updatedMessages.length - 1];
      // Only add if it's not already the last message
      if (!lastMessage || lastMessage.content !== lastTranscription) {
        const timestamp = Date.now();
        const userMessage = {
          id: generateMessageId("user", timestamp),
          role: "user" as const,
          content: lastTranscription,
          timestamp,
        };
        updatedMessages.push(userMessage);

        // Update conversation state with the latest transcription
        setConversation((prev) => ({
          ...prev,
          messages: [userMessage, ...prev.messages],
          updatedAt: timestamp,
          title: prev.title || generateConversationTitle(lastTranscription),
        }));
      }
    }

    // Oldest-first, like every other caller of fetchAIResponse.
    const previousMessages = [...updatedMessages]
      .sort((a, b) => a.timestamp - b.timestamp)
      .map((msg) => ({ role: msg.role, content: msg.content }));

    await processWithAI(action, effectiveSystemPrompt, previousMessages);
  };

  // Start continuous recording manually
  const startContinuousRecording = useCallback(async () => {
    try {
      setRecordingProgress(0);
      setError("");

      const deviceId =
        selectedAudioDevices.output.id !== "default"
          ? selectedAudioDevices.output.id
          : null;

      // Live text while recording (streaming-capable local models) and a warm brain for the reply
      warmBrain();
      await startLive();

      // Start a new continuous recording session
      await invoke<string>("start_system_audio_capture", {
        vadConfig: vadConfig,
        deviceId: deviceId,
      });
    } catch (err) {
      console.error("Failed to start continuous recording:", err);
      setError(`Failed to start recording: ${err}`);
    }
  }, [vadConfig, selectedAudioDevices.output.id, startLive, warmBrain]);

  // Ignore current recording (stop without transcription)
  const ignoreContinuousRecording = useCallback(async () => {
    try {
      if (!isContinuousMode || !isRecordingInContinuousMode) return;

      // Stop the capture without processing
      await invoke<string>("stop_system_audio_capture");

      // Reset states
      setRecordingProgress(0);
      setIsProcessing(false);
      setIsRecordingInContinuousMode(false);
    } catch (err) {
      console.error("Failed to ignore recording:", err);
      setError(`Failed to ignore recording: ${err}`);
    }
  }, [isContinuousMode, isRecordingInContinuousMode]);

  // AI Processing function
  const processWithAI = useCallback(
    async (
      transcription: string,
      prompt: string,
      previousMessages: Message[]
    ) => {
      if (abortControllerRef.current) {
        abortControllerRef.current.abort();
      }

      abortControllerRef.current = new AbortController();

      const tAI = performance.now();
      let firstMs: number | null = null;
      try {
        setIsAIProcessing(true);
        setLastAIResponse("");
        setError("");

        let fullResponse = "";

        const usePluelyAPI = await shouldUsePluelyAPI();
        if (!selectedAIProvider.provider && !usePluelyAPI) {
          setError("No AI provider selected.");
          return;
        }

        const provider = allAiProviders.find(
          (p) => p.id === selectedAIProvider.provider
        );
        if (!provider && !usePluelyAPI) {
          setError("AI provider config not found.");
          return;
        }

        try {
          for await (const chunk of fetchAIResponse({
            provider: usePluelyAPI ? undefined : provider,
            selectedProvider: selectedAIProvider,
            systemPrompt: prompt,
            history: previousMessages,
            userMessage: transcription,
            imagesBase64: [],
          })) {
            if (firstMs === null && chunk) firstMs = performance.now() - tAI;
            fullResponse += chunk;
            setLastAIResponse((prev) => prev + chunk);
          }
          setLatency({ stt_ms: sttMsRef.current, first_ms: firstMs, total_ms: performance.now() - tAI });
        } catch (aiError: any) {
          setError(aiError.message || "Failed to get AI response");
        }

        if (fullResponse) {
          const saved = { transcription, response: fullResponse, at: Date.now() };
          lastReplyRef.current = saved;
          saveLastReply(saved);
          const timestamp = Date.now();
          setConversation((prev) => ({
            ...prev,
            messages: [
              {
                id: generateMessageId("user", timestamp),
                role: "user" as const,
                content: transcription,
                timestamp,
              },
              {
                id: generateMessageId("assistant", timestamp + 1),
                role: "assistant" as const,
                content: fullResponse,
                timestamp: timestamp + 1,
              },
              ...prev.messages,
            ],
            updatedAt: timestamp,
            title: prev.title || generateConversationTitle(transcription),
          }));
        }
      } catch (err) {
        setError("Failed to get AI response");
      } finally {
        setIsAIProcessing(false);
        // No auto-restart - user manually controls when to start next recording
      }
    },
    [selectedAIProvider, allAiProviders, conversation.messages]
  );

  const startCapture = useCallback(async () => {
    try {
      setError("");
      myVoiceLinesRef.current = [];
      setMyVoiceLines([]);
      recentMacRef.current = [];
      setLastTranscription("");
      setLastAIResponse("");

      const hasAccess = await invoke<boolean>("check_system_audio_access");
      if (!hasAccess) {
        setSetupRequired(true);
        setIsPopoverOpen(true);
        return;
      }

      const isContinuous = !vadConfig.enabled;

      // Set up conversation
      const conversationId = generateConversationId("sysaudio");
      setConversation({
        id: conversationId,
        title: "",
        messages: [],
        createdAt: 0,
        updatedAt: 0,
      });

      setCapturing(true);
      setIsPopoverOpen(true);
      setIsContinuousMode(isContinuous);
      setRecordingProgress(0);

      // If continuous mode
      if (isContinuous) {
        setIsRecordingInContinuousMode(false);
        return;
      }

      // VAD mode: Start recording immediately
      // Stop any existing capture
      await invoke<string>("stop_system_audio_capture");

      const deviceId =
        selectedAudioDevices.output.id !== "default"
          ? selectedAudioDevices.output.id
          : null;

      // Start live STT before audio flows (loads the model) and warm the brain for the reply
      warmBrain();
      await startLive();

      // Start capture with VAD config
      await invoke<string>("start_system_audio_capture", {
        vadConfig: vadConfig,
        deviceId: deviceId,
      });
    } catch (err) {
      const errorMessage = err instanceof Error ? err.message : String(err);
      setError(errorMessage);
      setIsPopoverOpen(true);
    }
  }, [vadConfig, selectedAudioDevices.output.id, startLive, warmBrain]);

  const stopCapture = useCallback(async () => {
    try {
      // Abort any ongoing AI requests
      if (abortControllerRef.current) {
        abortControllerRef.current.abort();
        abortControllerRef.current = null;
      }

      // Stop the audio capture
      await invoke<string>("stop_system_audio_capture");
      await stopLive();
      setLiveTranscript("");
      myVoiceLinesRef.current = [];
      setMyVoiceLines([]);
      setMyVoiceNote("");

      // Reset ALL states
      setCapturing(false);
      setIsProcessing(false);
      setIsAIProcessing(false);
      setIsContinuousMode(false);
      setIsRecordingInContinuousMode(false);
      setRecordingProgress(0);
      // Keep the last reply on screen (until dismissed) unless the user turned that off.
      if (!keepReplyRef.current) {
        setLastTranscription("");
        setLastAIResponse("");
      }
      setError("");
      setIsPopoverOpen(false);
    } catch (err) {
      const errorMessage = err instanceof Error ? err.message : String(err);
      setError(`Failed to stop capture: ${errorMessage}`);
      console.error("Stop capture error:", err);
    }
  }, []);

  // Manual stop for continuous recording
  const manualStopAndSend = useCallback(async () => {
    try {
      if (!isContinuousMode) {
        console.warn("Not in continuous mode");
        return;
      }

      // Show processing state immediately
      setIsProcessing(true);

      // Trigger manual stop event
      await invoke("manual_stop_continuous");
    } catch (err) {
      const errorMessage = err instanceof Error ? err.message : String(err);
      setError(`Failed to manually stop: ${errorMessage}`);
      setIsProcessing(false); // Clear processing state on error
      console.error("Manual stop error:", err);
    }
  }, [isContinuousMode]);

  const handleSetup = useCallback(async () => {
    try {
      const platform = navigator.platform.toLowerCase();

      if (platform.includes("mac") || platform.includes("win")) {
        await invoke("request_system_audio_access");
      }

      // Delay to give the user time to grant permissions in the system dialog.
      await new Promise((resolve) => setTimeout(resolve, 3000));

      const hasAccess = await invoke<boolean>("check_system_audio_access");
      if (hasAccess) {
        setSetupRequired(false);
        await startCapture();
      } else {
        setSetupRequired(true);
        setError("Permission not granted. Please try the manual steps.");
      }
    } catch (err) {
      setError("Failed to request access. Please try the manual steps below.");
      setSetupRequired(true);
    }
  }, [startCapture]);

  useEffect(() => {
    const shouldOpenPopover =
      capturing ||
      setupRequired ||
      isAIProcessing ||
      !!lastAIResponse ||
      !!error;
    setIsPopoverOpen(shouldOpenPopover);
    resizeWindow(shouldOpenPopover);
  }, [
    capturing,
    setupRequired,
    isAIProcessing,
    lastAIResponse,
    error,
    resizeWindow,
  ]);

  // The toggle shortcut must see the CURRENT capture state. (It used to close over the state from the
  // first render, so it could only ever start capture: pressing it while capturing restarted it.)
  const captureCtl = useRef({ capturing, startCapture, stopCapture });
  captureCtl.current = { capturing, startCapture, stopCapture };
  useEffect(() => {
    globalShortcuts.registerSystemAudioCallback(async () => {
      const c = captureCtl.current;
      if (c.capturing) {
        await c.stopCapture();
      } else {
        await c.startCapture();
      }
    });
  }, []);

  useEffect(() => {
    return () => {
      if (abortControllerRef.current) {
        abortControllerRef.current.abort();
      }
      invoke("stop_system_audio_capture").catch(() => {});
      stopLive();
    };
  }, [stopLive]);

  // Debounced save to prevent race conditions and improve performance
  useEffect(() => {
    // Clear any pending save
    if (saveTimeoutRef.current) {
      clearTimeout(saveTimeoutRef.current);
    }

    // Only debounce if there are messages to save
    if (
      !conversation.id ||
      conversation.updatedAt === 0 ||
      conversation.messages.length === 0
    ) {
      return;
    }

    // Debounce saves (only save 500ms after last change)
    saveTimeoutRef.current = setTimeout(async () => {
      // Don't save if already saving (prevent concurrent saves)
      if (isSavingRef.current) {
        return;
      }

      try {
        isSavingRef.current = true;
        await saveConversation(conversation);
      } catch (error) {
        console.error("Failed to save system audio conversation:", error);
      } finally {
        isSavingRef.current = false;
      }
    }, CONVERSATION_SAVE_DEBOUNCE_MS);

    // Cleanup on unmount or dependency change
    return () => {
      if (saveTimeoutRef.current) {
        clearTimeout(saveTimeoutRef.current);
      }
    };
  }, [
    conversation.messages.length,
    conversation.title,
    conversation.id,
    conversation.updatedAt,
  ]);

  const startNewConversation = useCallback(() => {
    setConversation({
      id: generateConversationId("sysaudio"),
      title: "",
      messages: [],
      createdAt: 0,
      updatedAt: 0,
    });
    setLastTranscription("");
    setLastAIResponse("");
    setError("");
    setSetupRequired(false);
    setIsProcessing(false);
    setIsAIProcessing(false);
    setIsPopoverOpen(false);
    setUseSystemPrompt(true);
  }, []);

  // Update VAD configuration
  const updateVadConfiguration = useCallback(async (config: VadConfig) => {
    try {
      setVadConfig(config);
      safeLocalStorage.setItem("vad_config", JSON.stringify(config));
      await invoke("update_vad_config", { config });
    } catch (error) {
      console.error("Failed to update VAD config:", error);
    }
  }, []);

  useEffect(() => {
    if (capturing) {
      setIsContinuousMode(!vadConfig.enabled);

      if (!vadConfig.enabled) {
        setIsRecordingInContinuousMode(false);
      }
    }
  }, [vadConfig.enabled, capturing]);

  // Keyboard arrow key support for scrolling (local shortcut)
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (!isPopoverOpen) return;

      const scrollElement = scrollAreaRef.current?.querySelector(
        "[data-radix-scroll-area-viewport]"
      ) as HTMLElement;

      if (!scrollElement) return;

      const scrollAmount = 100; // pixels to scroll

      if (e.key === "ArrowDown") {
        e.preventDefault();
        scrollElement.scrollBy({ top: scrollAmount, behavior: "smooth" });
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        scrollElement.scrollBy({ top: -scrollAmount, behavior: "smooth" });
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [isPopoverOpen]);

  // Keyboard shortcuts for continuous mode recording (local shortcuts)
  useEffect(() => {
    const handleRecordingShortcuts = (e: KeyboardEvent) => {
      if (!isPopoverOpen || !isContinuousMode) return;
      if (isProcessing || isAIProcessing) return;

      // Enter: Start recording (when not recording) or Stop & Send (when recording)
      if (e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey) {
        e.preventDefault();
        if (!isRecordingInContinuousMode) {
          startContinuousRecording();
        } else {
          manualStopAndSend();
        }
      }

      // Escape: Ignore recording (when recording)
      if (e.key === "Escape" && isRecordingInContinuousMode) {
        e.preventDefault();
        ignoreContinuousRecording();
      }

      // Space: Start recording (when not recording) - only if not typing in input
      if (
        e.key === " " &&
        !isRecordingInContinuousMode &&
        !e.metaKey &&
        !e.ctrlKey &&
        !(e.target instanceof HTMLInputElement) &&
        !(e.target instanceof HTMLTextAreaElement)
      ) {
        e.preventDefault();
        startContinuousRecording();
      }
    };

    window.addEventListener("keydown", handleRecordingShortcuts);
    return () =>
      window.removeEventListener("keydown", handleRecordingShortcuts);
  }, [
    isPopoverOpen,
    isContinuousMode,
    isRecordingInContinuousMode,
    isProcessing,
    isAIProcessing,
    startContinuousRecording,
    manualStopAndSend,
    ignoreContinuousRecording,
  ]);

  /** One finished sentence from your microphone: transcribe it with the selected speech engine. */
  const handleMyVoiceAudio = useCallback(
    async (blob: Blob) => {
      if (!selectedSttProvider.provider) return;
      try {
        const providerConfig = allSttProviders.find((p) => p.id === selectedSttProvider.provider);
        const text = (
          await fetchSTT({ provider: providerConfig, selectedProvider: selectedSttProvider, audio: blob })
        ).trim();
        if (text.length < 2) return;
        // fetchSTT reports problems in-band as text (download notices, engine errors)
        if (/^(Local STT Error|Downloading|No local model|Local Parakeet|Pluely)/i.test(text)) {
          setMyVoiceNote(text);
          return;
        }
        const macSide = recentMacRef.current.filter((r) => Date.now() - r.at < 30000).map((r) => r.text);
        if (isEcho(text, macSide)) return; // the Mac's sound leaking into your mic
        setMyVoiceNote("");
        myVoiceLinesRef.current = [
          ...myVoiceLinesRef.current,
          { id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`, text, at: Date.now() },
        ].slice(-5);
        setMyVoiceLines(myVoiceLinesRef.current);
      } catch (e) {
        setMyVoiceNote(`My voice: ${e instanceof Error ? e.message : String(e)}`);
      }
    },
    [selectedSttProvider, allSttProviders]
  );

  // Turn My voice on/off from the shortcut (default Cmd/Ctrl+Shift+Y)
  useEffect(() => {
    globalShortcuts.registerCustomShortcutCallback("my_voice", () => toggleMyVoice());
  }, [toggleMyVoice]);

  // Close the reply panel (the reply itself stays recallable with the Last Reply shortcut).
  const dismissReply = useCallback(() => {
    setLastTranscription("");
    setLastAIResponse("");
    setError("");
    setIsPopoverOpen(false);
    resizeWindow(false);
  }, [resizeWindow]);

  // Latest values for the shortcut handler without re-subscribing on every render.
  const recallStateRef = useRef({ capturing, isProcessing, isAIProcessing, lastAIResponse });
  recallStateRef.current = { capturing, isProcessing, isAIProcessing, lastAIResponse };

  /** Last Reply shortcut: show the last reply; press again to hide it. Never interrupts a live reply. */
  const recallLastReply = useCallback(() => {
    const st = recallStateRef.current;
    if (st.isProcessing || st.isAIProcessing) return; // a reply is being produced and is already visible
    if (st.lastAIResponse) {
      if (!st.capturing) dismissReply(); // showing a kept/recalled reply: toggle it off
      return;
    }
    const saved = lastReplyRef.current ?? loadLastReply();
    if (!saved) {
      setError("No reply to show yet.");
      return;
    }
    setLastTranscription(saved.transcription);
    setLastAIResponse(saved.response); // the popover opens and the window resizes by itself
  }, [dismissReply]);

  useEffect(() => subscribe("recall-last-reply", () => recallLastReply()), [recallLastReply]);

  return {
    capturing,
    myVoice,
    setMyVoice,
    myVoiceLines,
    myVoiceNote,
    handleMyVoiceAudio,
    keepReplyOnStop,
    setKeepReplyOnStop,
    dismissReply,
    recallLastReply,
    isProcessing,
    isAIProcessing,
    lastTranscription,
    liveTranscript,
    latency,
    lastAIResponse,
    error,
    setupRequired,
    startCapture,
    stopCapture,
    handleSetup,
    isPopoverOpen,
    setIsPopoverOpen,
    // Conversation management
    conversation,
    setConversation,
    // AI processing
    processWithAI,
    // Context management
    useSystemPrompt,
    setUseSystemPrompt: updateUseSystemPrompt,
    contextContent,
    setContextContent: updateContextContent,
    startNewConversation,
    // Window resize
    resizeWindow,
    quickActions,
    addQuickAction,
    removeQuickAction,
    isManagingQuickActions,
    setIsManagingQuickActions,
    showQuickActions,
    setShowQuickActions,
    handleQuickActionClick,
    // VAD configuration
    vadConfig,
    updateVadConfiguration,
    // Continuous recording
    isContinuousMode,
    isRecordingInContinuousMode,
    recordingProgress,
    manualStopAndSend,
    startContinuousRecording,
    ignoreContinuousRecording,
    // Scroll area ref for keyboard navigation
    scrollAreaRef,
  };
}
