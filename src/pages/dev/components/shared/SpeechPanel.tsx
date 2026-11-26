import { useState } from "react";
import { CloudIcon, CpuIcon, MicVocalIcon } from "lucide-react";
import { Badge, Switch } from "@/components";
import { getLiveTextCatalog, setLiveTextCatalog } from "@/lib/live-text-pref";
import { useApp } from "@/contexts";
import { UseSettingsReturn } from "@/types";
import { LOCAL_MODELS_ID, LOCAL_PARAKEET_ID } from "@/lib/functions/local-stt.function";
import { useSttModels } from "@/hooks/useSttModels";
import { STTProviders } from "../stt-configs";
import { LocalModelsPanel } from "../speech/LocalModelsPanel";
import { ParakeetPanel } from "../speech/ParakeetPanel";
import { ChoiceCard, ChoiceGroup, SectionTitle } from "./ChoiceCard";

const LAST_CLOUD = "pluely_last_cloud_stt";
const isLocal = (id?: string) => id === LOCAL_MODELS_ID || id === LOCAL_PARAKEET_ID;

/** Everything about "the speech engine that listens": pick the engine, then configure only that one. */
export const SpeechPanel = ({
  settings,
  models,
}: {
  settings: UseSettingsReturn;
  models: ReturnType<typeof useSttModels>;
}) => {
  const { selectedSttProvider, onSetSelectedSttProvider, allSttProviders } = useApp();
  const active = selectedSttProvider.provider;
  const kind: "models" | "parakeet" | "cloud" = active === LOCAL_MODELS_ID ? "models" : active === LOCAL_PARAKEET_ID ? "parakeet" : "cloud";

  const cloud = allSttProviders.filter((p) => !isLocal(p.id));
  const downloaded = models.models.filter((m) => m.quants.some((q) => q.downloaded)).length;

  const remember = () => {
    if (active && !isLocal(active)) {
      try {
        localStorage.setItem(LAST_CLOUD, active);
      } catch {
        /* ignore */
      }
    }
  };

  const choose = (k: typeof kind) => {
    if (k === kind) return;
    remember();
    if (k === "models") onSetSelectedSttProvider({ provider: LOCAL_MODELS_ID, variables: {} });
    else if (k === "parakeet") onSetSelectedSttProvider({ provider: LOCAL_PARAKEET_ID, variables: { speaker_labels: "false" } });
    else {
      let last: string | null = null;
      try {
        last = localStorage.getItem(LAST_CLOUD);
      } catch {
        /* ignore */
      }
      const id = cloud.some((p) => p.id === last) ? last! : cloud[0]?.id;
      if (id) onSetSelectedSttProvider({ provider: id, variables: {} });
    }
  };

  const [liveText, setLiveText] = useState(getLiveTextCatalog());
  const noModelChosen = kind === "models" && !(selectedSttProvider.variables?.MODEL ?? selectedSttProvider.variables?.model);

  return (
    <div className="space-y-5">
      <SectionTitle
        title="Choose the speech engine that listens"
        hint="Offline engines keep audio on your device. Cloud providers need an API key."
      />
      <ChoiceGroup>
        <ChoiceCard
          selected={kind === "models"}
          onSelect={() => choose("models")}
          icon={<CpuIcon className="h-4 w-4" />}
          title="Offline models"
          subtitle="73 models (Whisper, Parakeet, Moonshine…). Download once, then no internet. Recommended."
          status={<span className="text-muted-foreground">{downloaded} downloaded</span>}
        />
        <ChoiceCard
          selected={kind === "parakeet"}
          onSelect={() => choose("parakeet")}
          icon={<MicVocalIcon className="h-4 w-4" />}
          title="Parakeet multitalker"
          subtitle="English, live words and speaker labels. About 1.1 GB."
        />
        <ChoiceCard
          selected={kind === "cloud"}
          onSelect={() => choose("cloud")}
          icon={<CloudIcon className="h-4 w-4" />}
          title="Cloud provider"
          subtitle="OpenAI Whisper, Groq, Deepgram, Google, Azure and more."
          status={<span className="text-muted-foreground">{cloud.length} providers</span>}
        />
      </ChoiceGroup>

      {noModelChosen && (
        <Badge variant="outline" className="border-amber-500/50 text-amber-600">
          Pick a downloaded model below and press “Use this model”
        </Badge>
      )}

      {kind === "models" && (
        <div className="flex items-start justify-between gap-4 rounded-xl border p-4">
          <div className="space-y-0.5">
            <p className="text-sm font-medium">Show live text while speaking</p>
            <p className="text-xs text-muted-foreground">
              Off is faster: the finished sentence is transcribed in about 0.1–0.3 s. On shows words as people
              speak but adds 0.3–1.4 s before the answer starts. Only models marked Streaming can do this.
            </p>
          </div>
          <Switch
            checked={liveText}
            onCheckedChange={(on) => {
              setLiveText(on);
              setLiveTextCatalog(on);
            }}
          />
        </div>
      )}
      {kind === "models" && <LocalModelsPanel state={models} />}
      {kind === "parakeet" && <ParakeetPanel />}
      {kind === "cloud" && <STTProviders {...settings} />}
    </div>
  );
};
