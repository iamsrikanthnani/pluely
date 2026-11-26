import { useSearchParams } from "react-router-dom";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components";
import { BrainIcon, MicIcon } from "lucide-react";
import { useSettings } from "@/hooks";
import { useSttModels } from "@/hooks/useSttModels";
import { PageLayout } from "@/layouts";
import { ActiveSetup } from "./components/shared/ActiveSetup";
import { AiPanel } from "./components/shared/AiPanel";
import { SpeechPanel } from "./components/shared/SpeechPanel";

type Tab = "ai" | "speech";

/** One place for everything about how the app listens and answers. */
const AiSpeech = () => {
  const settings = useSettings();
  const models = useSttModels();
  const [params, setParams] = useSearchParams();
  const tab: Tab = params.get("tab") === "speech" ? "speech" : "ai";
  const go = (t: Tab) => setParams({ tab: t }, { replace: true });

  return (
    <PageLayout
      title="AI & Speech"
      description="How the app listens (speech to text) and how it answers (the AI). Pick an engine, then tune it. Everything here is saved on this device."
    >
      <ActiveSetup models={models.models} onGo={go} />

      <Tabs value={tab} onValueChange={(v) => go(v as Tab)} className="space-y-5">
        <TabsList>
          <TabsTrigger value="ai" className="gap-1.5">
            <BrainIcon className="h-3.5 w-3.5" /> AI
          </TabsTrigger>
          <TabsTrigger value="speech" className="gap-1.5">
            <MicIcon className="h-3.5 w-3.5" /> Speech
          </TabsTrigger>
        </TabsList>

        <TabsContent value="ai">
          <AiPanel settings={settings} />
        </TabsContent>
        <TabsContent value="speech">
          <SpeechPanel settings={settings} models={models} />
        </TabsContent>
      </Tabs>
    </PageLayout>
  );
};

export default AiSpeech;
