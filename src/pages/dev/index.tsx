import { AIProviders, STTProviders, CliAgents } from "./components";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components";
import { useSettings } from "@/hooks";
import { PageLayout } from "@/layouts";
import { useApp } from "@/contexts";
import { LatencyTest } from "./components/cli-agents/LatencyTest";
import { Link } from "react-router-dom";

const DevSpace = () => {
  const settings = useSettings();
  const { selectedAIProvider } = useApp();

  return (
    <PageLayout
      title="Dev Space"
      description="Choose and tune your AI backend: coding-agent CLIs, API providers and speech. Test latency for each."
    >
      <Tabs defaultValue="cli" className="space-y-4">
        <TabsList>
          <TabsTrigger value="cli">CLI agents</TabsTrigger>
          <TabsTrigger value="api">API providers</TabsTrigger>
          <TabsTrigger value="speech">Speech</TabsTrigger>
        </TabsList>

        <TabsContent value="cli">
          <CliAgents />
        </TabsContent>

        <TabsContent value="api" className="space-y-4">
          {selectedAIProvider.provider && (
            <div className="space-y-2 rounded-lg border p-4">
              <h3 className="text-sm font-semibold">Speed of the selected provider</h3>
              <p className="text-xs text-muted-foreground">
                Currently selected: <span className="font-mono">{selectedAIProvider.provider}</span>
              </p>
              <LatencyTest providerId={selectedAIProvider.provider} variables={selectedAIProvider.variables ?? {}} />
            </div>
          )}
          <AIProviders {...settings} />
        </TabsContent>

        <TabsContent value="speech" className="space-y-4">
          <div className="rounded-lg border p-4 text-xs text-muted-foreground">
            Offline models (download, delete, accuracy and speed scores) are in{" "}
            <Link to="/speech-models" className="underline">
              Speech Models
            </Link>
            . Cloud speech providers are configured below.
          </div>
          <STTProviders {...settings} />
        </TabsContent>
      </Tabs>
    </PageLayout>
  );
};

export default DevSpace;
