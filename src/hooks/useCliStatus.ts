import { useCallback, useEffect, useState } from "react";
import { CliAgentName, CliStatus, checkCliAgent } from "@/lib/functions/cli-agent.function";

// `qodercli status` takes ~7 s to start, so share one result per agent across every component.
const cache = new Map<CliAgentName, CliStatus>();
const inflight = new Map<CliAgentName, Promise<CliStatus>>();
const listeners = new Set<() => void>();

function load(agent: CliAgentName, force: boolean): Promise<CliStatus> {
  if (!force && cache.has(agent)) return Promise.resolve(cache.get(agent)!);
  const running = inflight.get(agent);
  if (running) return running;
  const p = checkCliAgent(agent)
    .catch((e): CliStatus => ({ installed: false, path: null, version: null, logged_in: null, detail: String(e) }))
    .then((s) => {
      cache.set(agent, s);
      inflight.delete(agent);
      listeners.forEach((f) => f());
      return s;
    });
  inflight.set(agent, p);
  return p;
}

/** Install / login status of a CLI agent, shared and cached. `refresh()` re-checks. */
export function useCliStatus(agent: CliAgentName) {
  const [status, setStatus] = useState<CliStatus | null>(cache.get(agent) ?? null);
  const [loading, setLoading] = useState(!cache.has(agent));

  const refresh = useCallback(async () => {
    setLoading(true);
    setStatus(await load(agent, true));
    setLoading(false);
  }, [agent]);

  useEffect(() => {
    const sync = () => {
      const s = cache.get(agent);
      if (s) setStatus(s);
    };
    listeners.add(sync);
    if (!cache.has(agent)) load(agent, false).then(() => setLoading(false));
    return () => {
      listeners.delete(sync);
    };
  }, [agent]);

  return { status, loading, refresh };
}
