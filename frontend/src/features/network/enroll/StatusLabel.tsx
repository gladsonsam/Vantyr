import { cn } from "@/lib/utils";

export type LabelTone = "success" | "warning" | "destructive" | "muted";

const TONE: Record<LabelTone, string> = {
  success: "text-success",
  warning: "text-warning",
  destructive: "text-destructive",
  muted: "text-muted-foreground",
};

/** A status as coloured text, never a chip. */
export function StatusLabel({
  tone,
  label,
  className,
}: {
  tone: LabelTone;
  label: string;
  className?: string;
}) {
  return (
    <span
      className={cn("inline-flex items-center gap-1.5 text-sm font-medium", TONE[tone], className)}
    >
      {label}
    </span>
  );
}
