import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export interface SttQuant {
  quant: string;
  filename: string;
  size: number;
  downloaded: boolean;
  downloading: boolean;
  partial: number;
}

export interface SttModel {
  id: string;
  name: string;
  description: string;
  family: string;
  parameters: string;
  license: string;
  languages: string[];
  streaming: boolean;
  translate: boolean;
  language_detection: boolean;
  curated: boolean;
  default_quant: string;
  repository: string;
  quants: SttQuant[];
  accuracy_score: number;
  speed_score: number;
  wer: number | null;
  wer_language: string | null;
  rtf: number | null;
  rtf_kind: string | null;
}

export interface SttProgress {
  id: string;
  quant: string;
  state: "downloading" | "verifying" | "done" | "error" | "cancelled";
  downloaded: number;
  total: number;
  error?: string | null;
}

export const progressKey = (id: string, quant: string) => `${id}::${quant}`;

/** Handy-catalog local speech models: list, download (with live progress), cancel, delete. */
export function useSttModels() {
  const [models, setModels] = useState<SttModel[]>([]);
  const [progress, setProgress] = useState<Record<string, SttProgress>>({});
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const reloadTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const refresh = useCallback(async () => {
    try {
      setModels(await invoke<SttModel[]>("stt_catalog_list"));
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    refresh();
    let un: (() => void) | undefined;
    listen<SttProgress>("stt-catalog-progress", (e) => {
      const p = e.payload;
      const k = progressKey(p.id, p.quant);
      setProgress((prev) => {
        const next = { ...prev };
        // terminal states are kept briefly only for errors; others clear
        if (p.state === "done" || p.state === "cancelled") delete next[k];
        else next[k] = p;
        return next;
      });
      if (p.state !== "downloading") {
        // reload from disk once a transfer ends (debounced against bursts)
        if (reloadTimer.current) clearTimeout(reloadTimer.current);
        reloadTimer.current = setTimeout(refresh, 200);
      }
    }).then((f) => (un = f));
    return () => {
      un?.();
      if (reloadTimer.current) clearTimeout(reloadTimer.current);
    };
  }, [refresh]);

  const download = useCallback(
    async (id: string, quant: string) => {
      setProgress((prev) => ({
        ...prev,
        [progressKey(id, quant)]: { id, quant, state: "downloading", downloaded: 0, total: 0 },
      }));
      try {
        await invoke("stt_catalog_download", { id, quant });
      } catch (e) {
        setProgress((prev) => ({
          ...prev,
          [progressKey(id, quant)]: { id, quant, state: "error", downloaded: 0, total: 0, error: String(e) },
        }));
      }
    },
    []
  );

  const cancel = useCallback(
    (id: string, quant: string) => invoke("stt_catalog_cancel", { id, quant }),
    []
  );

  const remove = useCallback(
    async (id: string, quant: string) => {
      await invoke("stt_catalog_delete", { id, quant });
      await refresh();
    },
    [refresh]
  );

  return { models, progress, loading, error, refresh, download, cancel, remove };
}
