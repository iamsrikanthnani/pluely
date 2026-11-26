import { AgentCard } from "./AgentCard";

export const CliAgents = () => (
  <div className="space-y-4">
    <p className="text-xs text-muted-foreground">
      Use your own logged-in coding-agent CLIs as the AI. Nothing is sent to anyone except through those CLIs, and no
      API key is needed.
    </p>
    <AgentCard agent="claude" />
    <AgentCard agent="qoder" />
  </div>
);
