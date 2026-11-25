import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Message } from "@/types";

export const CLAUDE_CLI_ID = "claude-code-cli";

/**
 * Stream a reply from the user's own `claude` CLI (Claude Code subscription login).
 * Event-driven: chunks are yielded as the Rust side emits them.
 */
export async function* fetchClaudeCliResponse(params: {
  variables: Record<string, string>;
  systemPrompt?: string;
  history?: Message[];
  userMessage: string;
  imagesBase64?: string[];
  signal?: AbortSignal;
}): AsyncIterable<string> {
  const { variables, systemPrompt, history = [], userMessage, imagesBase64 = [], signal } = params;
  if (signal?.aborted) return;

  const queue: string[] = [];
  let done = false;
  let failure: string | null = null;
  let wake: (() => void) | null = null;
  const notify = () => {
    wake?.();
    wake = null;
  };

  const unChunk = await listen<string>("claude_cli_chunk", (e) => {
    queue.push(e.payload);
    notify();
  });
  const unDone = await listen("claude_cli_complete", () => {
    done = true;
    notify();
  });
  const onAbort = () => {
    invoke("claude_cli_cancel").catch(() => {});
  };
  signal?.addEventListener("abort", onAbort);

  const vars = Object.fromEntries(
    Object.entries(variables || {}).map(([k, v]) => [k.toUpperCase(), v])
  );

  // History is stored newest-first; the CLI needs chronological order.
  const chronological = [...history]
    .reverse()
    .map((m) => ({ role: m.role === "assistant" ? "assistant" : "user", content: m.content }));

  const run = invoke("claude_cli_stream", {
    userMessage,
    systemPrompt: systemPrompt || null,
    history: chronological,
    imagesBase64: imagesBase64.length ? imagesBase64 : null,
    model: vars.MODEL || null,
    claudePath: vars.CLAUDE_PATH || null,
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
    if (failure) yield `Claude CLI Error: ${failure}`;
  } finally {
    unChunk();
    unDone();
    signal?.removeEventListener("abort", onAbort);
  }
}
