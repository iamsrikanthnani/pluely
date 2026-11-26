import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { Button, Badge } from "@/components";
import { CheckCircle2Icon, XCircleIcon, RefreshCwIcon, CopyIcon, FlameIcon } from "lucide-react";
import { useApp } from "@/contexts";
import {
  CliAgentName,
  CliStatus,
  CLAUDE_CLI_ID,
  QODER_CLI_ID,
  checkCliAgent,
  modelVar,
  getCliState,
  CliState,
  warmCliAgent,
  getCliMetrics,
  subscribeCliMetrics,
} from "@/lib/functions/cli-agent.function";
import { LatencyTest } from "./LatencyTest";
import { CliModelPicker } from "./CliModelPicker";

const AGENTS: Record<
  CliAgentName,
  { title: string; providerId: string; install: string; login: string; note: string }
> = {
  claude: {
    title: "Claude Code",
    providerId: CLAUDE_CLI_ID,
    install: "brew install --cask claude-code",
    login: "Run `claude` once in a terminal and sign in with your Claude subscription.",
    note: "Models listed are the CLI's aliases. Your plan decides which ones work; the CLI reports an error for any it does not include. Kept warm in the background for fast replies.",
  },
  qoder: {
    title: "Qoder CLI",
    providerId: QODER_CLI_ID,
    install: "curl -fsSL https://qoder.com/install | bash",
    login: "Run `qodercli` once in a terminal and sign in with your Qoder account.",
    note: "Experimental: written from Qoder's docs and not yet tested against a real install. A new process starts for each message, so replies are slower than Claude's warm session.",
  },
};

const ms = (n: number | null | undefined) => (n == null ? "–" : n >= 1000 ? `${(n / 1000).toFixed(2)} s` : `${n} ms`);

export const AgentCard = ({ agent }: { agent: CliAgentName }) => {
  const cfg = AGENTS[agent];
  const { selectedAIProvider, onSetSelectedAIProvider } = useApp();
  const [status, setStatus] = useState<CliStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const active = selectedAIProvider.provider === cfg.providerId;
  const [model, setModel] = useState<string>(active ? modelVar(selectedAIProvider.variables) : agent === "claude" ? "haiku" : "");
  const [warming, setWarming] = useState(false);
  const [live, setLive] = useState<CliState | null>(null);
  // Live process badge (cheap, non-blocking call)
  useEffect(() => {
    let alive = true;
    const tick = () => getCliState(agent).then((st) => alive && setLive(st)).catch(() => {});
    tick();
    const t = setInterval(tick, 2000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [agent]);
  const metrics = useSyncExternalStore(subscribeCliMetrics, getCliMetrics).filter((m) => m.agent === agent).slice(0, 6);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const s = await checkCliAgent(agent);
      setStatus(s);
    } catch (e) {
      setStatus({ installed: false, path: null, version: null, logged_in: null, detail: String(e) });
    }
    setLoading(false);
  }, [agent]);

  useEffect(() => {
    refresh();
  }, [refresh]);

  const effectiveModel = model.trim();
  // keep the stored model in sync when it is edited elsewhere (provider settings)
  useEffect(() => {
    if (active) setModel(modelVar(selectedAIProvider.variables));
  }, [active, selectedAIProvider.variables?.model, selectedAIProvider.variables?.MODEL]);
  const useIt = () =>
    onSetSelectedAIProvider({
      provider: cfg.providerId,
      variables: { model: effectiveModel },
    });

  return (
    <div className="space-y-3 rounded-lg border p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <h3 className="text-sm font-semibold">{cfg.title}</h3>
          {active && (
            <Badge className="gap-1">
              <CheckCircle2Icon /> Active AI provider
            </Badge>
          )}
          {live && status?.installed && (
            <Badge
              variant="outline"
              className={
                live.state === "ready"
                  ? "border-emerald-500/50 text-emerald-600"
                  : live.state === "busy"
                  ? "border-sky-500/50 text-sky-600"
                  : live.state === "warming"
                  ? "border-amber-500/50 text-amber-600"
                  : "text-muted-foreground"
              }
              title={
                live.state === "cold"
                  ? "No process running: the next reply starts one (slow). Click Warm up."
                  : `Process running ${live.uptime_s}s, idle ${live.idle_s}s`
              }
            >
              {live.state === "ready" ? "● Warm" : live.state === "busy" ? "● Answering" : live.state === "warming" ? "● Starting" : "○ Cold"}
              {live.model ? ` · ${live.model}` : ""}
            </Badge>
          )}
        </div>
        <Button size="sm" variant="ghost" onClick={refresh} disabled={loading} title="Re-check install and login">
          <RefreshCwIcon className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
        </Button>
      </div>

      {/* status */}
      <div className="space-y-1 text-xs">
        {status?.installed ? (
          <>
            <p className="flex items-center gap-1.5">
              <CheckCircle2Icon className="h-3.5 w-3.5 text-emerald-500" /> Installed
              {status.version && <span className="text-muted-foreground">· {status.version}</span>}
            </p>
            <p className="break-all text-[11px] text-muted-foreground">{status.path}</p>
            <p className="flex items-center gap-1.5">
              {status.logged_in === true ? (
                <CheckCircle2Icon className="h-3.5 w-3.5 text-emerald-500" />
              ) : status.logged_in === false ? (
                <XCircleIcon className="h-3.5 w-3.5 text-destructive" />
              ) : null}
              <span className={status.logged_in === false ? "text-destructive" : "text-muted-foreground"}>{status.detail}</span>
            </p>
            {status.logged_in === false && <p className="text-[11px] text-muted-foreground">{cfg.login}</p>}
          </>
        ) : status ? (
          <>
            <p className="flex items-center gap-1.5 text-destructive">
              <XCircleIcon className="h-3.5 w-3.5" /> Not installed
            </p>
            <div className="flex items-center gap-2 rounded-md bg-muted px-2 py-1.5 font-mono text-[11px]">
              <span className="break-all">{cfg.install}</span>
              <button className="shrink-0" title="Copy" onClick={() => navigator.clipboard.writeText(cfg.install)}>
                <CopyIcon className="h-3.5 w-3.5" />
              </button>
            </div>
            <p className="text-[11px] text-muted-foreground">{cfg.login}</p>
          </>
        ) : (
          <p className="text-muted-foreground">Checking…</p>
        )}
      </div>

      {status?.installed && (
        <>
          {/* model */}
          <div className="space-y-1.5">
            <p className="text-[11px] font-medium text-muted-foreground">Model (from your subscription)</p>
            <div className="flex flex-wrap items-center gap-2">
              <CliModelPicker compact agent={agent} value={model} onChange={(m) => { setModel(m); if (active) onSetSelectedAIProvider({ provider: cfg.providerId, variables: { model: m } }); }} />
              <Button size="sm" onClick={useIt} variant={active ? "secondary" : "default"}>
                {active ? "Update model" : "Use as AI provider"}
              </Button>
              {agent === "claude" && (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={warming}
                  onClick={async () => {
                    setWarming(true);
                    await warmCliAgent("claude", effectiveModel);
                    setWarming(false);
                  }}
                  title="Start the process now so the first reply is fast"
                >
                  <FlameIcon className="h-3.5 w-3.5" /> {warming ? "Starting…" : "Warm up"}
                </Button>
              )}
            </div>
          </div>

          <LatencyTest providerId={cfg.providerId} variables={{ model: effectiveModel }} />

          {metrics.length > 0 && (
            <div className="space-y-1">
              <p className="text-[11px] font-medium text-muted-foreground">Recent replies</p>
              <div className="rounded-md border text-[11px]">
                {metrics.map((m) => (
                  <div key={m.at} className="flex flex-wrap items-center gap-x-3 border-b px-2 py-1 last:border-0">
                    <span className="w-16 text-muted-foreground">{new Date(m.at).toLocaleTimeString()}</span>
                    <span className="w-16">{m.model || "default"}</span>
                    <span>first word {ms(m.ttft_ms)}</span>
                    <span className="text-muted-foreground">total {ms(m.total_ms)}</span>
                    <Badge variant="outline" className="text-[10px]">
                      {m.reused ? "warm" : `cold start ${ms(m.spawn_ms)}`}
                    </Badge>
                  </div>
                ))}
              </div>
            </div>
          )}
        </>
      )}
      <p className="text-[11px] text-muted-foreground/80">{cfg.note}</p>
    </div>
  );
};
