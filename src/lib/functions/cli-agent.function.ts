import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Message } from "@/types";

export const CLAUDE_CLI_ID = "claude-code-cli";
export const QODER_CLI_ID = "qoder-cli";

export type CliAgentName = "claude" | "qoder";

export const cliAgentForProvider = (id?: string): CliAgentName | null =>
  id === CLAUDE_CLI_ID ? "claude" : id === QODER_CLI_ID ? "qoder" : null;

/** The settings UI stores variables lowercase ("model"); older code wrote "MODEL". Accept both. */
export const modelVar = (vars?: Record<string, string>) => vars?.model ?? vars?.MODEL ?? "";

export interface CliMetrics {
  agent: CliAgentName;
  model: string;
  reused: boolean;
  spawn_ms: number;
  ttft_ms: number | null;
  total_ms: number;
  chars: number;
  at: number;
}

// ---- tiny metrics store (Dev space shows the latest runs) ----
let metricsLog: CliMetrics[] = [];
const subs = new Set<() => void>();
export const getCliMetrics = () => metricsLog;
export const subscribeCliMetrics = (fn: () => void) => {
  subs.add(fn);
  return () => subs.delete(fn);
};
let metricsListening = false;
export const startCliMetricsListener = () => {
  if (metricsListening) return;
  metricsListening = true;
  listen<Omit<CliMetrics, "at">>("cli_agent_metrics", (e) => {
    metricsLog = [{ ...e.payload, at: Date.now() }, ...metricsLog].slice(0, 30);
    subs.forEach((f) => f());
  });
};
startCliMetricsListener();

export interface CliState {
  state: "cold" | "warming" | "ready" | "busy";
  model: string | null;
  uptime_s: number;
  idle_s: number;
}
export const getCliState = (agent: CliAgentName) => invoke<CliState>("cli_agent_state", { agent });

export interface CliStatus {
  installed: boolean;
  path: string | null;
  version: string | null;
  logged_in: boolean | null;
  detail: string;
}
export interface CliModelOption {
  id: string;
  label: string;
}
export const checkCliAgent = (agent: CliAgentName, cliPath?: string) =>
  invoke<CliStatus>("cli_agent_check", { agent, cliPath: cliPath || null });
export const listCliModels = (agent: CliAgentName, cliPath?: string) =>
  invoke<CliModelOption[]>("cli_agent_models", { agent, cliPath: cliPath || null });

/** Start the CLI process in the background so the first reply is fast (Claude only; no-op otherwise). */
export const warmCliAgent = (agent: CliAgentName, model?: string, systemPrompt?: string, cliPath?: string) =>
  invoke("cli_agent_warm", {
    agent,
    model: model || null,
    systemPrompt: systemPrompt || null,
    cliPath: cliPath || null,
  }).catch((e) => console.warn("CLI warm-up failed:", e));

/**
 * Stream a reply from the user's own CLI agent (their subscription login).
 * Event-driven: chunks are yielded as the Rust side emits them.
 */
export async function* fetchCliAgentResponse(params: {
  agent: CliAgentName;
  variables: Record<string, string>;
  systemPrompt?: string;
  history?: Message[];
  userMessage: string;
  imagesBase64?: string[];
  signal?: AbortSignal;
}): AsyncIterable<string> {
  const { agent, variables, systemPrompt, history = [], userMessage, imagesBase64 = [], signal } = params;
  if (signal?.aborted) return;

  const queue: string[] = [];
  let done = false;
  let failure: string | null = null;
  let wake: (() => void) | null = null;
  const notify = () => {
    wake?.();
    wake = null;
  };

  // Every event carries this id, so a cancelled or parallel request can never leak into this one.
  const requestId = crypto.randomUUID();
  const unChunk = await listen<{ request_id: string; text: string }>("cli_agent_chunk", (e) => {
    if (e.payload.request_id !== requestId) return;
    queue.push(e.payload.text);
    notify();
  });
  const unDone = await listen<{ request_id: string }>("cli_agent_complete", (e) => {
    if (e.payload.request_id !== requestId) return;
    done = true;
    notify();
  });
  const onAbort = () => {
    invoke("cli_agent_cancel", { requestId }).catch(() => {});
    done = true;
    notify();
  };
  signal?.addEventListener("abort", onAbort);

  const vars = Object.fromEntries(
    Object.entries(variables || {}).map(([k, v]) => [k.toUpperCase(), v])
  );

  // History arrives oldest-first (already trimmed to the last MAX_CONTEXT_EXCHANGES exchanges).
  const chronological = history.map((m) => ({
    role: m.role === "assistant" ? "assistant" : "user",
    content: m.content,
  }));

  const run = invoke("cli_agent_stream", {
    agent,
    userMessage,
    systemPrompt: systemPrompt || null,
    history: chronological,
    imagesBase64: imagesBase64.length ? imagesBase64 : null,
    model: vars.MODEL || null,
    cliPath: vars.CLI_PATH || null,
    requestId,
  }).catch((e) => {
    failure = typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
    done = true;
    notify();
  });

  try {
    while (!done || queue.length) {
      if (signal?.aborted) return;
      if (queue.length) {
        yield queue.shift()!;
        continue;
      }
      await new Promise<void>((resolve) => {
        wake = resolve;
      });
    }
    await run;
    if (failure) yield `${agent === "claude" ? "Claude" : "Qoder"} CLI Error: ${failure}`;
  } finally {
    unChunk();
    unDone();
    signal?.removeEventListener("abort", onAbort);
  }
}
