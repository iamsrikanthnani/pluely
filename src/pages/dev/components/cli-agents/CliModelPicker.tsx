import { useEffect, useState } from "react";
import { Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components";
import { Loader2Icon } from "lucide-react";
import { CliAgentName, CliModelOption, listCliModels } from "@/lib/functions/cli-agent.function";

// Radix Select items cannot use "" as a value, so the account default gets a sentinel.
const DEFAULT = "__default__";
const CUSTOM = "__custom__";

/**
 * Model dropdown for a CLI agent. Options come from the CLI itself (Claude: its aliases; Qoder:
 * `--list-models`), plus "Custom model id…". Your subscription decides which models work; the CLI
 * reports an error for one your plan does not include.
 */
export const CliModelPicker = ({
  agent,
  value,
  onChange,
  compact = false,
}: {
  agent: CliAgentName;
  value: string;
  onChange: (model: string) => void;
  compact?: boolean;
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
  const selected = customMode ? CUSTOM : value === "" ? DEFAULT : value;

  return (
    <div className="flex flex-wrap items-center gap-2">
      <Select
        value={loading ? undefined : selected}
        disabled={loading}
        onValueChange={(v) => {
          if (v === CUSTOM) {
            setForceCustom(true);
            return;
          }
          setForceCustom(false);
          onChange(v === DEFAULT ? "" : v);
        }}
      >
        <SelectTrigger className={compact ? "h-8 min-w-56 text-xs" : "h-11 min-w-64"}>
          {loading ? (
            <span className="flex items-center gap-2 text-muted-foreground">
              Loading models <Loader2Icon className="h-3.5 w-3.5 animate-spin" />
            </span>
          ) : (
            <SelectValue placeholder="Choose a model" />
          )}
        </SelectTrigger>
        <SelectContent>
          {models.map((m) => (
            <SelectItem key={m.id || DEFAULT} value={m.id || DEFAULT}>
              {m.label}
            </SelectItem>
          ))}
          <SelectItem value={CUSTOM}>Custom model id…</SelectItem>
        </SelectContent>
      </Select>
      {customMode && (
        <Input
          autoFocus={forceCustom}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder="model id"
          className={compact ? "h-8 w-48 text-xs" : "h-11 w-56"}
        />
      )}
    </div>
  );
};
