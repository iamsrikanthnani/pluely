import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button, Switch, Badge } from "@/components";
import { CheckCircle2Icon, DownloadIcon, Loader2Icon } from "lucide-react";
import { useApp } from "@/contexts";
import { subscribe } from "@/lib/tauri-events";

type Status = { downloaded: boolean; missing: string[]; dir: string };
type Progress = { model: string; downloaded: number; total: number };
const mb = (b: number) => `${Math.round(b / 1e6)} MB`;

/** Offline English Parakeet with live text and speaker labels (ONNX; ~1.1 GB, downloaded once). */
export const ParakeetPanel = () => {
  const { selectedSttProvider, onSetSelectedSttProvider } = useApp();
  const [status, setStatus] = useState<Status | null>(null);
  const [downloading, setDownloading] = useState(false);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [error, setError] = useState("");

  const refresh = useCallback(async () => {
    try {
      setStatus(await invoke<Status>("local_parakeet_model_status"));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    refresh();
    return subscribe<Progress>("local-stt-download-progress", (e) => setProgress(e.payload));
  }, [refresh]);

  const download = async () => {
    setDownloading(true);
    setError("");
    try {
      await invoke("local_parakeet_download_models");
    } catch (e) {
      setError(String(e));
    }
    setDownloading(false);
    setProgress(null);
    refresh();
  };

  const labels = (selectedSttProvider.variables?.speaker_labels ?? selectedSttProvider.variables?.SPEAKER_LABELS) === "true";

  return (
    <div className="space-y-4 rounded-xl border p-4">
      <div className="flex items-center gap-2">
        <h3 className="text-sm font-semibold">Parakeet multitalker</h3>
        {status?.downloaded ? (
          <Badge variant="outline" className="gap-1 border-emerald-500/50 text-emerald-600">
            <CheckCircle2Icon /> Ready
          </Badge>
        ) : (
          <Badge variant="outline">Not downloaded</Badge>
        )}
      </div>
      <p className="text-xs text-muted-foreground">
        English, fully offline. Shows words while people speak and can tell speakers apart. Uses about 1.1 GB of disk
        and more CPU than the catalog models.
      </p>

      {!status?.downloaded && (
        <div className="space-y-2">
          <Button size="sm" onClick={download} disabled={downloading}>
            {downloading ? <Loader2Icon className="h-3.5 w-3.5 animate-spin" /> : <DownloadIcon className="h-3.5 w-3.5" />}
            {downloading ? "Downloading…" : "Download models (~1.1 GB)"}
          </Button>
          {downloading && progress && (
            <p className="text-[11px] text-muted-foreground">
              {progress.model} · {mb(progress.downloaded)}
              {progress.total > 0 ? ` of ${mb(progress.total)}` : ""}
            </p>
          )}
          {status && status.missing.length > 0 && !downloading && (
            <p className="text-[11px] text-muted-foreground">Missing: {status.missing.join(", ")}</p>
          )}
        </div>
      )}

      <div className="flex items-center justify-between gap-4 border-t pt-3">
        <div>
          <p className="text-xs font-medium">Label speakers</p>
          <p className="text-[11px] text-muted-foreground">
            Prefix each turn with “Speaker 1:”, “Speaker 2:” when more than one voice is detected.
          </p>
        </div>
        <Switch
          checked={labels}
          onCheckedChange={(on) =>
            onSetSelectedSttProvider({
              provider: selectedSttProvider.provider,
              variables: { ...selectedSttProvider.variables, speaker_labels: on ? "true" : "false" },
            })
          }
        />
      </div>
      {error && <p className="text-xs text-destructive">{error}</p>}
    </div>
  );
};
