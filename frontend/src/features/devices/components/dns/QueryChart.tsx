import { useState } from "react";
import { cn, fmtDateTime, parseTimestamp } from "@/lib/utils";
import { seriesHasBlocked } from "./statsWindowText";
import type { DnsStats, StatsWindow } from "@/features/network/runtime/types";

export type ChartSeries = DnsStats["series"];

const DAY_MS = 86_400_000;

/** Within about a day only the time matters; over a longer range only the date does. */
function axisLabel(at: number, span: number) {
  const date = new Date(at);
  return span <= DAY_MS * 1.5
    ? date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })
    : date.toLocaleDateString([], { month: "short", day: "numeric" });
}

const W = 720;
const H = 160;

/**
 * Observations over time as bars. When every bucket carries a blocked count (the demo) the bars stack
 * allowed under blocked; otherwise (the real server sends a total per bucket only) they are one series,
 * with no allowed/blocked split. Dependency-free; hovering a bar shows that bucket's counts.
 */
export function QueryChart({
  series,
  noun = "lookups",
  window,
}: {
  series: ChartSeries;
  /** The requested window labels the axis; actual timestamps never imply continuous coverage. */
  window?: StatsWindow;
  /** What the buckets count, for the chart's accessible name. */
  noun?: string;
}) {
  const [hover, setHover] = useState<number | null>(null);
  const max = Math.max(1, ...series.map((bucket) => bucket.total));
  const gap = 3;
  const barWidth = (W - gap * (series.length - 1)) / series.length;
  const first = series[0];
  const last = series[series.length - 1];
  const split = seriesHasBlocked(series);
  const startAt = window?.requestedStart ?? window?.actualStart ?? first?.at;
  const endAt = window?.requestedEnd ?? window?.actualEnd ?? last?.at;
  const startMs = parseTimestamp(startAt ?? "")?.getTime();
  const endMs = parseTimestamp(endAt ?? "")?.getTime();
  const labels =
    startMs === undefined || endMs === undefined
      ? []
      : (["start", "middle", "end"] as const).map((place, step) => ({
          place,
          text: axisLabel(startMs + ((endMs - startMs) * step) / 2, endMs - startMs),
        }));
  const active = hover === null ? null : series[hover];
  return (
    <div className="space-y-2">
      <QueryChartPlot
        setHover={setHover}
        split={split}
        noun={noun}
        series={series}
        barWidth={barWidth}
        gap={gap}
        max={max}
        hover={hover}
        active={active}
      />
      <div className="flex justify-between text-xs text-muted-foreground tabular-nums">
        {labels.map(({ place, text }) => (
          <span key={place} className={cn(place === "middle" && "max-sm:hidden")}>
            {text}
          </span>
        ))}
      </div>
    </div>
  );
}

function QueryChartBar({
  bucket,
  setHover,
  index,
  x,
  gap,
  barWidth,
  blockedHeight,
  allowedHeight,
  hover,
  split,
}: {
  bucket: import("@/features/network/runtime/types").DnsSeriesPoint;
  setHover: import("react").Dispatch<import("react").SetStateAction<number | null>>;
  index: number;
  x: number;
  gap: 3;
  barWidth: number;
  blockedHeight: number;
  allowedHeight: number;
  hover: number | null;
  split: boolean;
}) {
  return (
    <g key={bucket.at} onMouseEnter={() => setHover(index)}>
      <rect x={x - gap / 2} y={0} width={barWidth + gap} height={H} fill="transparent" />
      <rect
        x={x}
        y={H - blockedHeight - allowedHeight}
        width={barWidth}
        height={Math.max(allowedHeight, 0)}
        rx={1.5}
        className="fill-primary"
        opacity={hover === null || hover === index ? 1 : 0.55}
      />
      {split ? (
        <rect
          x={x}
          y={H - blockedHeight}
          width={barWidth}
          height={Math.max(blockedHeight, 0)}
          rx={1.5}
          className="fill-destructive"
          opacity={hover === null || hover === index ? 1 : 0.55}
        />
      ) : null}
    </g>
  );
}

function QueryChartPlot({
  setHover,
  split,
  noun,
  series,
  barWidth,
  gap,
  max,
  hover,
  active,
}: {
  setHover: import("react").Dispatch<import("react").SetStateAction<number | null>>;
  split: boolean;
  noun: string;
  series: import("@/features/network/runtime/types").DnsSeriesPoint[];
  barWidth: number;
  gap: 3;
  max: number;
  hover: number | null;
  active: import("@/features/network/runtime/types").DnsSeriesPoint | null;
}) {
  return (
    <div className="relative" onMouseLeave={() => setHover(null)}>
      <svg
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        className="block h-40 w-full"
        role="img"
        aria-label={split ? `Allowed and blocked ${noun} over time` : `${noun} over time`}
      >
        {[0.25, 0.5, 0.75].map((line) => (
          <line
            key={line}
            x1={0}
            x2={W}
            y1={H * line}
            y2={H * line}
            className="stroke-border/60"
            strokeWidth={1}
            vectorEffect="non-scaling-stroke"
          />
        ))}
        {series.map((bucket, index) => {
          const x = index * (barWidth + gap);
          const blockedCount = split ? (bucket.blocked ?? 0) : 0;
          const allowedHeight = ((bucket.total - blockedCount) / max) * (H - 4);
          const blockedHeight = (blockedCount / max) * (H - 4);
          return (
            <QueryChartBar
              bucket={bucket}
              setHover={setHover}
              index={index}
              x={x}
              gap={gap}
              barWidth={barWidth}
              blockedHeight={blockedHeight}
              allowedHeight={allowedHeight}
              hover={hover}
              split={split}
              key={bucket.at}
            />
          );
        })}
      </svg>
      {active ? (
        <div
          className="pointer-events-none absolute top-0 z-10 -translate-x-1/2 rounded-md border border-border bg-popover px-3 py-2 text-xs shadow-sm"
          style={{
            left: `${Math.min(88, Math.max(12, ((hover! + 0.5) / series.length) * 100))}%`,
          }}
        >
          <div className="mb-1 text-muted-foreground">{fmtDateTime(active.at)}</div>
          {split ? (
            <>
              <div className="font-medium tabular-nums text-primary">
                {(active.total - (active.blocked ?? 0)).toLocaleString()} allowed
              </div>
              <div className="font-medium tabular-nums text-destructive">
                {(active.blocked ?? 0).toLocaleString()} blocked
              </div>
            </>
          ) : (
            <div className="font-medium tabular-nums text-primary">
              {active.total.toLocaleString()} {noun}
            </div>
          )}
        </div>
      ) : null}
    </div>
  );
}
