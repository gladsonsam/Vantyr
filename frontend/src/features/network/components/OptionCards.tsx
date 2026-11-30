import { Check } from "lucide-react";
import { cn } from "@/lib/utils";

export interface OptionCard<T extends string> {
  value: T;
  /** What the choice does, in plain words. */
  title: string;
  /** One line on what happens when it is chosen. */
  description: string;
}

/**
 * One card per choice, each saying what it does, for settings where a bare label ("NXDOMAIN") would not
 * tell you what to pick. A radio group: one is always selected, arrow keys move between them.
 */
export function OptionCards<T extends string>({
  label,
  value,
  options,
  disabled,
  onChange,
}: {
  label: string;
  value: T;
  options: readonly OptionCard<T>[];
  disabled?: boolean;
  onChange: (next: T) => void;
}) {
  return (
    <div role="radiogroup" aria-label={label} className="grid gap-2 sm:grid-cols-3">
      {options.map((option) => {
        const selected = option.value === value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={selected}
            disabled={disabled}
            onClick={() => onChange(option.value)}
            className={cn(
              "flex flex-col gap-1 rounded-lg border px-4 py-3 text-left outline-none transition-colors",
              "focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50",
              selected
                ? "border-primary bg-primary/10"
                : "border-border/70 hover:border-border hover:bg-muted/40",
            )}
          >
            <span className="flex items-center justify-between gap-2 text-sm font-medium">
              {option.title}
              {selected ? <Check className="size-4 text-primary" aria-hidden="true" /> : null}
            </span>
            <span className="text-[0.8125rem] text-muted-foreground">{option.description}</span>
          </button>
        );
      })}
    </div>
  );
}
