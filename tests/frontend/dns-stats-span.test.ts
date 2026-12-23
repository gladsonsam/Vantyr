import { describe, expect, test } from "bun:test";
import {
  blockedTrend,
  coveredSeries,
  statsSpanLabel,
  statsSpanText,
} from "../../frontend/src/features/network/runtime/statsSpan";
import type { StatsWindow } from "../../frontend/src/features/network/runtime/types";
import { fmtClock } from "../../frontend/src/lib/utils";

const now = new Date(2026, 11, 20, 18, 0, 0);
const hoursAgo = (hours: number) => new Date(now.getTime() - hours * 3_600_000).toISOString();
const covering = (hours: number, patch: Partial<StatsWindow> = {}): StatsWindow => ({
  requested: "24h",
  actualStart: hoursAgo(hours),
  actualEnd: now.toISOString(),
  requestedStart: hoursAgo(24),
  requestedEnd: now.toISOString(),
  retainedDays: 1,
  shortened: true,
  limitedBy: "unknown",
  ...patch,
});

describe("statsSpanText", () => {
  test("says how long only when all of it is covered", () => {
    expect(statsSpanText(covering(24, { shortened: false }), now)).toBe("last 24 hours");
    expect(statsSpanText(covering(23.95), now)).toBe("last 24 hours");
  });

  test("says since when otherwise", () => {
    expect(statsSpanText(covering(3), now)).toBe(`since ${fmtClock(hoursAgo(3))}`);
    const yesterday = statsSpanText(covering(20), now);
    expect(yesterday).toStartWith("since ");
    expect(yesterday).toContain("19");
    expect(statsSpanLabel("Lookups", covering(24, { shortened: false }), now)).toBe(
      "Lookups, last 24 hours",
    );
    expect(statsSpanLabel("Lookups", covering(3), now)).toBe(
      `Lookups since ${fmtClock(hoursAgo(3))}`,
    );
  });
});

describe("the charts", () => {
  const series = Array.from({ length: 24 }, (_, i) => ({ at: hoursAgo(24 - i), total: i }));

  test("leave out the hours before the figures start", () => {
    expect(coveredSeries(series, covering(3.5)).map((point) => point.total)).toEqual([
      20, 21, 22, 23,
    ]);
    expect(coveredSeries(series, covering(24, { shortened: false }))).toHaveLength(24);
  });

  test("show blocked lookups only when every bucket counted them", () => {
    expect(blockedTrend(series)).toBeUndefined();
    expect(blockedTrend(series.map((point) => ({ ...point, blocked: 0 })))).toHaveLength(24);
    expect(blockedTrend([{ at: hoursAgo(1), total: 1, blocked: 1 }, series[0]!])).toBeUndefined();
  });
});
