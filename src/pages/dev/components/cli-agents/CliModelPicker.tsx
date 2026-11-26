import { useEffect, useState } from "react";
import { Input } from "@/components";
import { Loader2Icon } from "lucide-react";
import { CliAgentName, CliModelOption, listCliModels } from "@/lib/functions/cli-agent.function";

const CUSTOM = "__custom__";

/**
 * Model dropdown for a CLI agent. Options come from the CLI itself (Claude: its aliases; Qoder:
 * `--list-models`), plus "Custom…" for any other model id. What your subscription allows is enforced
 * by the CLI, which reports an error for a model your plan does not include.
 */
export const CliModelPicker = ({
  agent,
  value,
  onChange,
}: {
  agent: CliAgentName;
  value: string;
  onChange: (model: string) => void;
}) => {
  const [models, setModels] = useState<CliModelOption[]>([]);
  const [loading, setLoading] = useState(true);
  const [forceCustom, setForceCustom] = useState(false);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    listCliModels(agent)
      .then((m) => alive && setModels(m))
      .catch(() => alive && setModels([{ id: "", label: "Account default" }]))
      .finally(() => alive && setLoading(false));
    return () => {
      alive = false;
    };
  }, [agent]);

  const known = models.some((m) => m.id === value);
  const customMode = forceCustom || (!loading && value !== "" && !known);

  return (
    <div className="flex flex-wrap items-center gap-2">
      <select
        value={customMode ? CUSTOM : value}
        disabled={loading}
        onChange={(e) => {
          if (e.target.value === CUSTOM) {
            setForceCustom(true);
          } else {
            setForceCustom(false);
            onChange(e.target.value);
          }
        }}
        className="h-11 min-w-56 rounded-md border border-input/50 bg-background px-3 text-sm"
      >
        {models.map((m) => (
          <option key={m.id || "default"} value={m.id}>
            {m.label}
            {m.id && m.id !== m.label ? ` (${m.id})` : ""}
          </option>
        ))}
        <option value={CUSTOM}>Custom model id…</option>
      </select>
      {loading && <Loader2Icon className="h-4 w-4 animate-spin text-muted-foreground" />}
      {customMode && (
        <Input
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder="model id"
          className="h-11 w-56"
        />
      )}
    </div>
  );
};
