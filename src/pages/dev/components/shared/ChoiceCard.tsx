import { ReactNode } from "react";
import { CheckCircle2Icon } from "lucide-react";
import { cn } from "@/lib/utils";

/** A big selectable card (radio-style) used to choose between engines/providers. */
export const ChoiceCard = ({
  selected,
  onSelect,
  icon,
  title,
  subtitle,
  status,
  disabled = false,
}: {
  selected: boolean;
  onSelect: () => void;
  icon: ReactNode;
  title: string;
  subtitle: string;
  /** small line at the bottom, e.g. "Installed · logged in" */
  status?: ReactNode;
  disabled?: boolean;
}) => (
  <button
    type="button"
    role="radio"
    aria-checked={selected}
    disabled={disabled}
    onClick={onSelect}
    className={cn(
      "relative flex min-w-[200px] flex-1 flex-col gap-1.5 rounded-xl border p-4 text-left transition-colors",
      selected ? "border-primary bg-primary/5 ring-1 ring-primary/30" : "hover:bg-muted/50",
      disabled && "cursor-not-allowed opacity-60"
    )}
  >
    <div className="flex items-center gap-2">
      <span className={cn("text-muted-foreground", selected && "text-primary")}>{icon}</span>
      <span className="text-sm font-semibold">{title}</span>
      {selected && <CheckCircle2Icon className="ml-auto h-4 w-4 text-primary" />}
    </div>
    <p className="text-xs text-muted-foreground">{subtitle}</p>
    {status && <div className="mt-1 text-[11px]">{status}</div>}
  </button>
);

export const ChoiceGroup = ({ children }: { children: ReactNode }) => (
  <div role="radiogroup" className="flex flex-wrap gap-3">
    {children}
  </div>
);

export const SectionTitle = ({ title, hint }: { title: string; hint?: string }) => (
  <div className="space-y-0.5">
    <h2 className="text-sm font-semibold">{title}</h2>
    {hint && <p className="text-xs text-muted-foreground">{hint}</p>}
  </div>
);
