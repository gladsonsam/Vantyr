import { fmtClock, parseTimestamp } from "@/lib/utils";
import type { DnsSeriesPoint, StatsRange, StatsWindow } from "./types";

const RANGE_TEXT: Record<StatsRange, string> = {
  "24h": "last 24 hours",
  "7d": "last 7 days",
  "30d": "last 30 days",
};

/** A start this close to the requested one is just the first lookup of a full window. */
const CLOSE_ENOUGH_MS = 10 * 60_000;

/** "14:50" today, "20 Dec, 14:50" before that. */
function startText(start: Date, now: Date): string {
  const clock = fmtClock(start.toISOString());
  if (start.toDateString() === now.toDateString()) return clock;
  const day = start.toLocaleDateString([], {
    day: "numeric",
    month: "short",
    ...(start.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
  return `${day}, ${clock}`;
}

/** When the figures really start, or `null` when they cover everything that was asked for. */
function realStart(window: StatsWindow): Date | null {
  if (!window.shortened) return null;
  const start = parseTimestamp(window.actualStart);
  if (!start) return null;
  const asked = parseTimestamp(window.requestedStart);
  return asked && start.getTime() - asked.getTime() < CLOSE_ENOUGH_MS ? null : start;
}

/** The time some statistics really cover: "last 24 hours", or "since 14:50" when less is kept. */
export function statsSpanText(window: StatsWindow, now = new Date()): string {
  const start = realStart(window);
  return start ? `since ${startText(start, now)}` : RANGE_TEXT[window.requested];
}

/** "Lookups, last 24 hours" or "Lookups since 14:50". */
export function statsSpanLabel(what: string, window: StatsWindow, now = new Date()): string {
  return `${what}${realStart(window) ? "" : ","} ${statsSpanText(window, now)}`;
}

/** The buckets inside the time that is really covered, so empty hours before it are not charted. */
export function coveredSeries(series: DnsSeriesPoint[], window: StatsWindow): DnsSeriesPoint[] {
  const start = realStart(window)?.getTime();
  if (start === undefined || series.length < 2) return series;
  const width = Date.parse(series[1]!.at) - Date.parse(series[0]!.at);
  return series.filter((point) => Date.parse(point.at) + width > start);
}

/** The blocked trend, or nothing when the server did not count blocked lookups per bucket. */
export function blockedTrend(series: DnsSeriesPoint[]): number[] | undefined {
  const values = series.map((point) => point.blocked);
  return values.length > 1 && values.every((value) => value !== undefined) ? values : undefined;
}
