import { useEffect, useMemo, useRef, useState } from "react";
import { Button, Input, Badge, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components";
import {
  DownloadIcon,
  Trash2Icon,
  CheckCircle2Icon,
  XIcon,
  Loader2Icon,
  SearchIcon,
  ZapIcon,
  StarIcon,
} from "lucide-react";
import { useApp } from "@/contexts";
import { useSttModels, progressKey, SttModel } from "@/hooks/useSttModels";
import { LOCAL_MODELS_ID } from "@/lib/functions/local-stt.function";
import { cn } from "@/lib/utils";

const fmtSize = (bytes: number) =>
  bytes >= 1e9 ? `${(bytes / 1e9).toFixed(2)} GB` : `${Math.round(bytes / 1e6)} MB`;

const ScoreBar = ({ label, value, title }: { label: string; value: number; title: string }) => (
  <div className="flex items-center gap-2" title={title}>
    <span className="w-14 text-[11px] text-muted-foreground">{label}</span>
    <div className="h-1.5 w-24 overflow-hidden rounded-full bg-muted">
      <div
        className={cn(
          "h-full rounded-full",
          value >= 70 ? "bg-emerald-500" : value >= 40 ? "bg-amber-500" : "bg-red-500/80"
        )}
        style={{ width: `${Math.max(3, value)}%` }}
      />
    </div>
    <span className="w-7 text-right text-[11px] tabular-nums text-muted-foreground">{value}</span>
  </div>
);

type Filter = "all" | "recommended" | "streaming" | "downloaded";
type Sort = "default" | "accuracy" | "speed" | "size";

const ModelCard = ({
  model,
  quant,
  setQuant,
  state,
}: {
  model: SttModel;
  quant: string;
  setQuant: (q: string) => void;
  state: ReturnType<typeof useSttModels>;
}) => {
  const { selectedSttProvider, onSetSelectedSttProvider } = useApp();
  const { progress, download, cancel, remove } = state;
  const q = model.quants.find((x) => x.quant === quant) ?? model.quants[0];
  const prog = progress[progressKey(model.id, q.quant)];
  const busy = q.downloading || prog?.state === "downloading" || prog?.state === "verifying";
  const pct = prog && prog.total > 0 ? Math.min(100, (prog.downloaded / prog.total) * 100) : 0;
  const active =
    selectedSttProvider.provider === LOCAL_MODELS_ID &&
    selectedSttProvider.variables?.MODEL === `${model.id}|${q.quant}`;
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleteError, setDeleteError] = useState("");

  const use = () =>
    onSetSelectedSttProvider({
      provider: LOCAL_MODELS_ID,
      variables: { ...(selectedSttProvider.variables ?? {}), MODEL: `${model.id}|${q.quant}` },
    });

  return (
    <div className={cn("rounded-lg border p-4 space-y-3", active && "border-primary bg-primary/5")}>
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <h3 className="text-sm font-semibold">{model.name}</h3>
            {model.curated && (
              <Badge variant="secondary" className="gap-1">
                <StarIcon /> Recommended
              </Badge>
            )}
            {model.streaming && (
              <Badge variant="outline" className="gap-1">
                <ZapIcon /> Streaming
              </Badge>
            )}
            <Badge variant="outline">{model.family}</Badge>
            {model.parameters && <Badge variant="outline">{model.parameters}</Badge>}
            {active && (
              <Badge className="gap-1">
                <CheckCircle2Icon /> In use
              </Badge>
            )}
          </div>
          <p className="text-xs text-muted-foreground">{model.description}</p>
          <p className="text-[11px] text-muted-foreground/80">
            {model.languages.length === 0
              ? "Language-agnostic"
              : model.languages.length <= 4
              ? model.languages.join(", ")
              : `${model.languages.length} languages`}
            {model.translate && " · translation"}
            {model.license && ` · ${model.license}`}
          </p>
          <div className="flex flex-wrap gap-x-5 gap-y-1 pt-1">
            <ScoreBar
              label="Accuracy"
              value={model.accuracy_score}
              title={
                model.wer != null
                  ? `Word error rate ${model.wer.toFixed(1)}% on FLEURS (${model.wer_language}). Score = 100·e^(−WER/15).`
                  : "Not benchmarked"
              }
            />
            <ScoreBar
              label="Speed"
              value={model.speed_score}
              title={
                model.rtf != null
                  ? `${model.rtf.toFixed(1)}× real time on Handy's reference machine (${model.rtf_kind === "gpu" ? "GPU" : "CPU"}, Ryzen 4750U). Your device will differ. Score = 100·(1−e^(−rtf/8)).`
                  : "Not benchmarked (assumed slow)"
              }
            />
          </div>
        </div>

        <Select value={q.quant} onValueChange={setQuant} disabled={busy}>
          <SelectTrigger
            size="sm"
            className="h-8 w-44 shrink-0 text-xs"
            title="Quantization: smaller is faster and lighter, larger is more accurate"
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {model.quants.map((x) => (
              <SelectItem key={x.quant} value={x.quant} className="text-xs">
                {x.quant} · {fmtSize(x.size)}
                {x.downloaded ? " ✓" : ""}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      {busy && (
        <div className="space-y-1">
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
            <div
              className={cn("h-full bg-primary transition-all", prog?.state === "verifying" && "animate-pulse")}
              style={{ width: `${prog?.state === "verifying" ? 100 : pct}%` }}
            />
          </div>
          <p className="text-[11px] text-muted-foreground">
            {prog?.state === "verifying"
              ? "Verifying checksum…"
              : prog && prog.total > 0
              ? `${fmtSize(prog.downloaded)} of ${fmtSize(prog.total)} (${pct.toFixed(0)}%)`
              : "Starting…"}
          </p>
        </div>
      )}

      {(prog?.state === "error" || deleteError) && (
        <p className="text-xs text-destructive">{prog?.error || deleteError}</p>
      )}

      <div className="flex items-center gap-2">
        {q.downloaded ? (
          <>
            <Button size="sm" variant={active ? "secondary" : "default"} onClick={use} disabled={active}>
              {active ? "In use" : "Use this model"}
            </Button>
            {confirmDelete ? (
              <>
                <Button
                  size="sm"
                  variant="destructive"
                  onClick={async () => {
                    try {
                      await remove(model.id, q.quant);
                      setDeleteError("");
                    } catch (e) {
                      setDeleteError(String(e));
                    }
                    setConfirmDelete(false);
                  }}
                >
                  Delete {fmtSize(q.size)}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => setConfirmDelete(false)}>
                  Keep
                </Button>
              </>
            ) : (
              <Button size="sm" variant="outline" onClick={() => setConfirmDelete(true)} disabled={busy}>
                <Trash2Icon className="h-3.5 w-3.5" /> Delete
              </Button>
            )}
          </>
        ) : busy ? (
          <Button size="sm" variant="outline" onClick={() => cancel(model.id, q.quant)}>
            {prog?.state === "verifying" ? (
              <Loader2Icon className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <XIcon className="h-3.5 w-3.5" />
            )}
            Cancel
          </Button>
        ) : (
          <Button size="sm" onClick={() => download(model.id, q.quant)}>
            <DownloadIcon className="h-3.5 w-3.5" />
            {q.partial > 0 ? `Resume (${fmtSize(q.partial)} done)` : `Download ${fmtSize(q.size)}`}
          </Button>
        )}
      </div>
    </div>
  );
};

export const LocalModelsPanel = ({ state }: { state: ReturnType<typeof useSttModels> }) => {
  const { models, loading, error } = state;
  const { selectedSttProvider } = useApp();

  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("recommended");
  // Open on "Downloaded" once, when something is downloaded, so your active model is the first thing you see.
  const autoFiltered = useRef(false);
  useEffect(() => {
    if (autoFiltered.current || loading) return;
    autoFiltered.current = true;
    if (models.some((m) => m.quants.some((q) => q.downloaded))) setFilter("downloaded");
  }, [loading, models]);
  const [sort, setSort] = useState<Sort>("default");
  const [quants, setQuants] = useState<Record<string, string>>({});

  const quantFor = (m: SttModel) =>
    quants[m.id] ??
    m.quants.find((x) => x.downloaded)?.quant ??
    (m.quants.some((x) => x.quant === m.default_quant) ? m.default_quant : m.quants[0].quant);

  const visible = useMemo(() => {
    const t = query.trim().toLowerCase();
    const list = models.filter((m) => {
      if (filter === "recommended" && !m.curated) return false;
      if (filter === "streaming" && !m.streaming) return false;
      if (filter === "downloaded" && !m.quants.some((q) => q.downloaded)) return false;
      if (!t) return true;
      return `${m.name} ${m.family} ${m.description} ${m.id}`.toLowerCase().includes(t);
    });
    const smallest = (m: SttModel) => Math.min(...m.quants.map((q) => q.size));
    if (sort === "accuracy") list.sort((a, b) => b.accuracy_score - a.accuracy_score || b.speed_score - a.speed_score);
    else if (sort === "speed") list.sort((a, b) => b.speed_score - a.speed_score || b.accuracy_score - a.accuracy_score);
    else if (sort === "size") list.sort((a, b) => smallest(a) - smallest(b));
    return list;
  }, [models, query, filter, sort]);

  const downloadedCount = models.filter((m) => m.quants.some((q) => q.downloaded)).length;
  const usingLocal = selectedSttProvider.provider === LOCAL_MODELS_ID;

  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-3">
        <div className="relative">
          <SearchIcon className="absolute left-2.5 top-2.5 h-4 w-4 text-muted-foreground" />
          <Input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={`Search ${models.length} models (name, family, language…)`}
            className="pl-8"
          />
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {(
            [
              ["recommended", "Recommended"],
              ["streaming", "Streaming"],
              ["downloaded", `Downloaded (${downloadedCount})`],
              ["all", `All (${models.length})`],
            ] as [Filter, string][]
          ).map(([k, label]) => (
            <Button
              key={k}
              size="sm"
              variant={filter === k ? "default" : "outline"}
              className="h-7 text-xs"
              onClick={() => setFilter(k)}
            >
              {label}
            </Button>
          ))}
        </div>
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <span>Sort by</span>
          <Select value={sort} onValueChange={(v) => setSort(v as Sort)}>
            <SelectTrigger size="sm" className="h-7 w-48 text-xs">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="default" className="text-xs">Recommended</SelectItem>
              <SelectItem value="accuracy" className="text-xs">Accuracy (best first)</SelectItem>
              <SelectItem value="speed" className="text-xs">Speed (fastest first)</SelectItem>
              <SelectItem value="size" className="text-xs">Size (smallest first)</SelectItem>
            </SelectContent>
          </Select>
        </div>
        <div className="rounded-md border bg-muted/30 p-3 text-[11px] leading-relaxed text-muted-foreground">
          <p>
            <span className="font-medium text-foreground">Fastest replies:</span> Parakeet TDT-CTC 110M (English,
            135 MB) transcribes a finished sentence in about 0.1 s on Apple Silicon.
          </p>
          <p>
            <span className="font-medium text-foreground">Words on screen while you speak:</span> any model marked
            Streaming (e.g. Moonshine Streaming, Parakeet Unified). Streaming shows live text but finalizing a
            sentence takes 0.3-1.4 s, so it is not faster overall.
          </p>
        </div>
        {!usingLocal && downloadedCount > 0 && (
          <p className="text-xs text-muted-foreground">
            Click “Use this model” on a downloaded model to switch your speech provider to it.
          </p>
        )}
      </div>

      {error && <p className="text-xs text-destructive">{error}</p>}
      {loading && <p className="text-xs text-muted-foreground">Loading models…</p>}

      <div className="flex flex-col gap-3">
        {visible.map((m) => (
          <ModelCard
            key={m.id}
            model={m}
            state={state}
            quant={quantFor(m)}
            setQuant={(q) => setQuants((prev) => ({ ...prev, [m.id]: q }))}
          />
        ))}
        {!loading && visible.length === 0 && (
          <p className="text-xs text-muted-foreground">No models match.</p>
        )}
      </div>

      <p className="text-[11px] text-muted-foreground/70">
        Accuracy and speed scores come from Handy's published benchmarks (FLEURS word error rate; speed measured on
        a Ryzen 4750U), so treat them as relative guides: speed on your Mac will differ. Model catalog and engine from
        Handy and transcribe.cpp (MIT). Models are downloaded from Hugging Face under their own licences.
      </p>
    </div>
  );
};

