import { useEffect, useState, useSyncExternalStore } from "react";
import { Badge, Button } from "@/components";
import { CheckCircle2Icon, CopyIcon, FlameIcon, RefreshCwIcon, XCircleIcon } from "lucide-react";
import { useApp } from "@/contexts";
import {
  CliAgentName,
  CliState,
  CLAUDE_CLI_ID,
  QODER_CLI_ID,
  getCliMetrics,
  getCliState,
  modelVar,
  subscribeCliMetrics,
  warmCliAgent,
} from "@/lib/functions/cli-agent.function";
import { useCliStatus } from "@/hooks/useCliStatus";
import { LatencyTest } from "./LatencyTest";
import { CliModelPicker } from "./CliModelPicker";

const AGENTS: Record<CliAgentName, { title: string; providerId: string; install: string; login: string; note: string }> = {
  claude: {
    title: "Claude Code",
    providerId: CLAUDE_CLI_ID,
    install: "brew install --cask claude-code",
    login: "Run `claude` once in a terminal and sign in with your Claude subscription.",
    note: "Models are the CLI's aliases; your plan decides which work and the CLI reports an error for any it doesn't include. Kept warm in the background, so replies skip the 3-30 s startup.",
  },
  qoder: {
    title: "Qoder",
    providerId: QODER_CLI_ID,
    install: "curl -fsSL https://qoder.com/install | bash",
    login: "Run `qodercli` once in a terminal and sign in with your Qoder account.",
    note: "The model list comes from your CLI. Qoder's own servers take about 3 s to start answering whichever model you pick.",
  },
};

const ms = (n: number | null | undefined) => (n == null ? "–" : n >= 1000 ? `${(n / 1000).toFixed(2)} s` : `${n} ms`);

/** Setup for the CLI agent that is currently selected: status, model, warm-up, speed test, recent replies. */
export const AgentCard = ({ agent }: { agent: CliAgentName }) => {
  const cfg = AGENTS[agent];
  const { selectedAIProvider, onSetSelectedAIProvider } = useApp();
  const { status, loading, refresh } = useCliStatus(agent);
  const model = modelVar(selectedAIProvider.variables);
  const [warming, setWarming] = useState(false);
  const [live, setLive] = useState<CliState | null>(null);
  const metrics = useSyncExternalStore(subscribeCliMetrics, getCliMetrics).filter((m) => m.agent === agent).slice(0, 6);

  useEffect(() => {
    let alive = true;
    const tick = () => getCliState(agent).then((s) => alive && setLive(s)).catch(() => {});
    tick();
    const t = setInterval(tick, 2000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [agent]);

  const setModel = (m: string) => onSetSelectedAIProvider({ provider: cfg.providerId, variables: { model: m } });

  return (
    <div className="space-y-4 rounded-xl border p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="text-sm font-semibold">{cfg.title} setup</h3>
        <Button size="sm" variant="ghost" onClick={refresh} disabled={loading} title="Re-check install and login">
          <RefreshCwIcon className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
        </Button>
      </div>

      {/* install + login */}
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
          <div className="space-y-1.5 border-t pt-4">
            <p className="text-xs font-medium">Model</p>
            <CliModelPicker agent={agent} value={model} onChange={setModel} />
          </div>

          <div className="space-y-2 border-t pt-4">
            <div className="flex flex-wrap items-center gap-2">
              <p className="text-xs font-medium">Speed</p>
              {live && (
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
                  title={live.state === "cold" ? "No process running: the next reply starts one (slow)." : `Running ${live.uptime_s}s, idle ${live.idle_s}s`}
                >
                  {live.state === "ready" ? "● Warm" : live.state === "busy" ? "● Answering" : live.state === "warming" ? "● Starting" : "○ Cold"}
                </Badge>
              )}
              <Button
                size="sm"
                variant="outline"
                disabled={warming}
                onClick={async () => {
                  setWarming(true);
                  await warmCliAgent(agent, model);
                  setWarming(false);
                }}
                title="Start the process now so the first reply is fast"
              >
                <FlameIcon className="h-3.5 w-3.5" /> {warming ? "Starting…" : "Warm up"}
              </Button>
            </div>
            <LatencyTest providerId={cfg.providerId} variables={{ model }} />
            {metrics.length > 0 && (
              <div className="rounded-md border text-[11px]">
                {metrics.map((m) => (
                  <div key={m.at} className="flex flex-wrap items-center gap-x-3 border-b px-2 py-1 last:border-0">
                    <span className="w-16 text-muted-foreground">{new Date(m.at).toLocaleTimeString()}</span>
                    <span className="w-16 truncate">{m.model || "default"}</span>
                    <span>first word {ms(m.ttft_ms)}</span>
                    <span className="text-muted-foreground">total {ms(m.total_ms)}</span>
                    <Badge variant="outline" className="text-[10px]">
                      {m.reused ? "warm" : `cold start ${ms(m.spawn_ms)}`}
                    </Badge>
                  </div>
                ))}
              </div>
            )}
          </div>
        </>
      )}
      <p className="text-[11px] text-muted-foreground/80">{cfg.note}</p>
    </div>
  );
};
