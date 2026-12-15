import { useState } from "react";
import { Button } from "@/components";
import { ZapIcon, Loader2Icon } from "lucide-react";
import { useApp } from "@/contexts";
import { fetchAIResponse } from "@/lib/functions/ai-response.function";

type Run = { ttft: number | null; total: number; chars: number; error?: string };

const ms = (n: number | null) => (n == null ? "–" : n >= 1000 ? `${(n / 1000).toFixed(2)} s` : `${Math.round(n)} ms`);
const median = (xs: number[]) => {
  if (!xs.length) return null;
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
};

/**
 * Sends a tiny prompt through a provider N times and reports time-to-first-token and total time.
 * Works for CLI agents and HTTP providers alike. Run 1 is usually the cold start.
 */
export const LatencyTest = ({
  providerId,
  variables,
  runs = 3,
}: {
  providerId: string;
  variables: Record<string, string>;
  runs?: number;
}) => {
  const { allAiProviders } = useApp();
  const [results, setResults] = useState<Run[]>([]);
  const [running, setRunning] = useState(false);

  const test = async () => {
    const provider = allAiProviders.find((p) => p.id === providerId);
    setRunning(true);
    setResults([]);
    const out: Run[] = [];
    for (let i = 0; i < runs; i++) {
      const t0 = performance.now();
      let ttft: number | null = null;
      let text = "";
      try {
        for await (const chunk of fetchAIResponse({
          provider,
          selectedProvider: { provider: providerId, variables },
          systemPrompt: "Answer in at most 8 words.",
          history: [],
          userMessage: `Reply with a short greeting. (test ${i + 1})`,
        })) {
          if (ttft === null && chunk) ttft = performance.now() - t0;
          text += chunk;
        }
        const failed = /^(Claude|Qoder) CLI Error|^API request failed|^Network error|^Error/.test(text);
        out.push({ ttft, total: performance.now() - t0, chars: text.length, error: failed ? text.slice(0, 160) : undefined });
      } catch (e) {
        out.push({ ttft, total: performance.now() - t0, chars: text.length, error: String(e).slice(0, 160) });
      }
      setResults([...out]);
      if (out[out.length - 1].error) break;
    }
    setRunning(false);
  };

  const ok = results.filter((r) => !r.error);
  return (
    <div className="space-y-2">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="outline" onClick={test} disabled={running}>
          {running ? <Loader2Icon className="h-3.5 w-3.5 animate-spin" /> : <ZapIcon className="h-3.5 w-3.5" />}
          Test speed ({runs} runs)
        </Button>
        {ok.length > 1 && (
          <span className="text-[11px] text-muted-foreground">
            median first word {ms(median(ok.map((r) => r.ttft ?? r.total)))} · total {ms(median(ok.map((r) => r.total)))}
          </span>
        )}
      </div>
      {results.length > 0 && (
        <div className="rounded-md border text-[11px]">
          {results.map((r, i) => (
            <div key={i} className="flex items-center gap-3 border-b px-2 py-1 last:border-0">
              <span className="w-10 text-muted-foreground">Run {i + 1}</span>
              {r.error ? (
                <span className="text-destructive">{r.error}</span>
              ) : (
                <>
                  <span>first word {ms(r.ttft)}</span>
                  <span className="text-muted-foreground">total {ms(r.total)}</span>
                  {i === 0 && results.length > 1 && <span className="text-muted-foreground/70">(includes cold start)</span>}
                </>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
