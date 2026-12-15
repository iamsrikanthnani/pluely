import { BrainCircuitIcon, KeyRoundIcon, TerminalIcon } from "lucide-react";
import { Badge } from "@/components";
import { useApp } from "@/contexts";
import { UseSettingsReturn } from "@/types";
import {
  CLAUDE_CLI_ID,
  QODER_CLI_ID,
  CliAgentName,
  cliAgentForProvider,
} from "@/lib/functions/cli-agent.function";
import { useCliStatus } from "@/hooks/useCliStatus";
import { AIProviders } from "../ai-configs";
import { AgentCard } from "../cli-agents/AgentCard";
import { LatencyTest } from "../cli-agents/LatencyTest";
import { ChoiceCard, ChoiceGroup, SectionTitle } from "./ChoiceCard";

const LAST_API = "pluely_last_api_provider";

const cliSummary = (s: ReturnType<typeof useCliStatus>) =>
  s.loading && !s.status ? (
    <span className="text-muted-foreground">Checking…</span>
  ) : !s.status?.installed ? (
    <Badge variant="outline" className="border-amber-500/50 text-amber-600">Not installed</Badge>
  ) : s.status.logged_in === false ? (
    <Badge variant="outline" className="border-destructive/50 text-destructive">Not logged in</Badge>
  ) : (
    <span className="text-emerald-600">● Installed{s.status.logged_in ? " · signed in" : ""}</span>
  );

/** Everything about "the AI that answers": pick the engine, then configure only that one. */
export const AiPanel = ({ settings }: { settings: UseSettingsReturn }) => {
  const { selectedAIProvider, onSetSelectedAIProvider, allAiProviders } = useApp();
  const claude = useCliStatus("claude");
  const qoder = useCliStatus("qoder");

  const active = selectedAIProvider.provider;
  const agent = cliAgentForProvider(active);
  const kind: "claude" | "qoder" | "api" = agent ?? "api";

  const apiProviders = allAiProviders.filter((p) => !cliAgentForProvider(p.id));
  const rememberApi = () => active && !agent && safeSet(LAST_API, active);

  const chooseCli = (a: CliAgentName) => {
    rememberApi();
    const id = a === "claude" ? CLAUDE_CLI_ID : QODER_CLI_ID;
    if (active === id) return;
    // Claude defaults to Haiku: about 0.6 s to the first word versus about 0.9 s for Sonnet (measured).
    onSetSelectedAIProvider({ provider: id, variables: a === "claude" ? { model: "haiku" } : {} });
  };

  const chooseApi = () => {
    if (!agent && active) return;
    const last = safeGet(LAST_API);
    const id = apiProviders.some((p) => p.id === last) ? last! : apiProviders[0]?.id;
    if (id) onSetSelectedAIProvider({ provider: id, variables: {} });
  };

  return (
    <div className="space-y-5">
      <SectionTitle
        title="Choose the AI that answers"
        hint="Coding-agent CLIs use your own subscription with no API key. API providers use a key you enter."
      />
      <ChoiceGroup>
        <ChoiceCard
          selected={kind === "claude"}
          onSelect={() => chooseCli("claude")}
          icon={<BrainCircuitIcon className="h-4 w-4" />}
          title="Claude Code"
          subtitle="Fastest: about 0.6 s to the first word with Haiku. Uses your Claude subscription."
          status={cliSummary(claude)}
        />
        <ChoiceCard
          selected={kind === "qoder"}
          onSelect={() => chooseCli("qoder")}
          icon={<TerminalIcon className="h-4 w-4" />}
          title="Qoder"
          subtitle="Many models (Qwen, Kimi, GLM, DeepSeek…). About 3 s to the first word. Uses your Qoder account."
          status={cliSummary(qoder)}
        />
        <ChoiceCard
          selected={kind === "api"}
          onSelect={chooseApi}
          icon={<KeyRoundIcon className="h-4 w-4" />}
          title="API provider"
          subtitle="OpenAI, Anthropic, Gemini, Groq, OpenRouter, Ollama or any custom endpoint."
          status={
            kind === "api" && active ? (
              <span className="text-muted-foreground">{active}</span>
            ) : (
              <span className="text-muted-foreground">{apiProviders.length} providers</span>
            )
          }
        />
      </ChoiceGroup>

      {agent ? (
        <AgentCard agent={agent} />
      ) : (
        <div className="space-y-4">
          {active && (
            <div className="space-y-2 rounded-xl border p-4">
              <h3 className="text-sm font-semibold">Speed of this provider</h3>
              <LatencyTest providerId={active} variables={selectedAIProvider.variables ?? {}} />
            </div>
          )}
          <AIProviders {...settings} />
        </div>
      )}
    </div>
  );
};

function safeGet(k: string) {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
}
function safeSet(k: string, v: string) {
  try {
    localStorage.setItem(k, v);
  } catch {
    /* ignore */
  }
}
