import { useEffect, useState } from "react";
import { Badge, Button } from "@/components";
import { BrainIcon, MicIcon } from "lucide-react";
import { useApp } from "@/contexts";
import { CliState, cliAgentForProvider, getCliState, modelVar } from "@/lib/functions/cli-agent.function";
import { LOCAL_MODELS_ID, LOCAL_PARAKEET_ID } from "@/lib/functions/local-stt.function";
import { SttModel } from "@/hooks/useSttModels";

const Row = ({
  icon,
  label,
  title,
  detail,
  badges,
  onChange,
}: {
  icon: React.ReactNode;
  label: string;
  title: string;
  detail?: string;
  badges?: React.ReactNode;
  onChange: () => void;
}) => (
  <div className="flex min-w-[260px] flex-1 items-start gap-3">
    <div className="mt-0.5 rounded-md bg-primary/10 p-2 text-primary">{icon}</div>
    <div className="min-w-0 flex-1 space-y-1">
      <p className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">{label}</p>
      <p className="truncate text-sm font-semibold">{title}</p>
      {detail && <p className="truncate text-xs text-muted-foreground">{detail}</p>}
      {badges && <div className="flex flex-wrap gap-1.5 pt-0.5">{badges}</div>}
    </div>
    <Button size="sm" variant="ghost" className="shrink-0 text-xs" onClick={onChange}>
      Change
    </Button>
  </div>
);

/** One glance at what the app is using right now: the AI that answers and the speech engine that listens. */
export const ActiveSetup = ({
  models,
  onGo,
}: {
  models: SttModel[];
  onGo: (tab: "ai" | "speech") => void;
}) => {
  const { selectedAIProvider, selectedSttProvider, allAiProviders, allSttProviders } = useApp();

  // ---- AI ----
  const agent = cliAgentForProvider(selectedAIProvider.provider);
  const [live, setLive] = useState<CliState | null>(null);
  useEffect(() => {
    if (!agent) {
      setLive(null);
      return;
    }
    let alive = true;
    const tick = () => getCliState(agent).then((s) => alive && setLive(s)).catch(() => {});
    tick();
    const t = setInterval(tick, 2500);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [agent]);

  const aiId = selectedAIProvider.provider;
  const aiModel = modelVar(selectedAIProvider.variables) || (selectedAIProvider.variables?.model ?? "");
  const aiTitle = !aiId
    ? "Not set up"
    : agent === "claude"
    ? "Claude Code"
    : agent === "qoder"
    ? "Qoder"
    : allAiProviders.find((p) => p.id === aiId)?.isCustom
    ? "Custom provider"
    : aiId;
  const aiDetail = !aiId
    ? "Choose how the app should answer"
    : agent
    ? `${aiModel || "account default model"} · your subscription`
    : aiModel
    ? `${aiModel} · API key`
    : "API key";

  // ---- Speech ----
  const sttId = selectedSttProvider.provider;
  const [catId, catQuant] = ((selectedSttProvider.variables?.MODEL ?? selectedSttProvider.variables?.model) || "").split("|");
  const catModel = models.find((m) => m.id === catId);
  const sttTitle = !sttId
    ? "Not set up"
    : sttId === LOCAL_MODELS_ID
    ? catModel?.name ?? "No model chosen"
    : sttId === LOCAL_PARAKEET_ID
    ? "Parakeet multitalker"
    : allSttProviders.find((p) => p.id === sttId)?.isCustom
    ? "Custom provider"
    : sttId;
  const sttDetail = !sttId
    ? "Choose how the app should listen"
    : sttId === LOCAL_MODELS_ID
    ? catModel
      ? `${catQuant} · offline`
      : "Pick a downloaded model in the Speech tab"
    : sttId === LOCAL_PARAKEET_ID
    ? "English · offline · speaker labels"
    : "cloud · API key";

  const stateBadge =
    live &&
    (live.state === "ready" ? (
      <Badge variant="outline" className="border-emerald-500/50 text-emerald-600">● Warm</Badge>
    ) : live.state === "busy" ? (
      <Badge variant="outline" className="border-sky-500/50 text-sky-600">● Answering</Badge>
    ) : live.state === "warming" ? (
      <Badge variant="outline" className="border-amber-500/50 text-amber-600">● Starting</Badge>
    ) : (
      <Badge variant="outline" className="text-muted-foreground">○ Cold: first reply is slower</Badge>
    ));

  return (
    <div className="rounded-xl border bg-card p-4">
      <p className="mb-3 text-xs font-medium text-muted-foreground">Active setup</p>
      <div className="flex flex-wrap gap-x-8 gap-y-4">
        <Row
          icon={<BrainIcon className="h-4 w-4" />}
          label="AI that answers"
          title={aiTitle}
          detail={aiDetail}
          badges={stateBadge}
          onChange={() => onGo("ai")}
        />
        <Row
          icon={<MicIcon className="h-4 w-4" />}
          label="Speech to text"
          title={sttTitle}
          detail={sttDetail}
          badges={
            sttId === LOCAL_MODELS_ID && catModel?.streaming ? <Badge variant="outline">Streaming</Badge> : undefined
          }
          onChange={() => onGo("speech")}
        />
      </div>
    </div>
  );
};
