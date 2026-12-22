import type { ReactNode } from "react";
import { Sparkline } from "@/components/common/Sparkline";
import { cn } from "@/lib/utils";

/**
 * One figure: its name, the number with a quiet detail beside it, and a trend line along the bottom
 * edge. `hue` is a text-* class (e.g. text-info) and colours the line only.
 */
export function StatCard({
  label,
  value,
  delta,
  trend,
  trendMax,
  hue,
}: {
  label: string;
  value: ReactNode;
  delta?: ReactNode;
  /** Omit when there is no per-bucket data: no trend is ever invented. */
  trend?: number[];
  trendMax?: number;
  hue: string;
}) {
  return (
    <div className="flex h-full min-w-0 flex-col overflow-hidden rounded-xl border border-border/70 bg-card/40">
      <div className="space-y-1 px-5 pt-4 pb-5">
        <div className="text-sm text-muted-foreground">{label}</div>
        <div className="flex flex-wrap items-baseline justify-between gap-x-3">
          <span className="truncate text-2xl font-semibold tabular-nums tracking-tight">
            {value}
          </span>
          {delta ? (
            <span className="text-sm tabular-nums text-muted-foreground">{delta}</span>
          ) : null}
        </div>
      </div>
      {trend ? (
        <Sparkline values={trend} max={trendMax} className={cn("mt-auto block h-14 w-full", hue)} />
      ) : null}
    </div>
  );
}
