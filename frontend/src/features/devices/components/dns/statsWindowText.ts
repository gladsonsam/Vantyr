import type { DnsStats, StatsWindow } from "@/features/network/runtime/types";

/**
 * What to say when statistics cover less than was asked. `unknown` only means some may be missing:
 * it is not proof that anything was removed.
 */
export function shortenedWindowText(window: StatsWindow): string {
  if (window.limitedBy === "unknown") return "Some history may be missing";
  return window.retainedDays === 1
    ? "Only the last day is kept"
    : `Only the last ${window.retainedDays} days are kept`;
}

/** True only when every bucket carries its own blocked count (the demo). The real server sends totals only. */
export function seriesHasBlocked(series: DnsStats["series"]): boolean {
  return series.length > 0 && series.every((bucket) => typeof bucket.blocked === "number");
}
