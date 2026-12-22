import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import type { AgentMetricPoint, AgentMetricsResponse } from "@/api/types";
import { agentQueries } from "@/api/queries/agents";
import { StatCard } from "@/components/common/StatCard";

const HOURS = 1;
const REFRESH_MS = 30_000;
/** Enough to show the shape of an hour without turning the line into noise. */
const TREND_POINTS = 40;

type Metric = "cpu_pct" | "mem_pct" | "disk_pct";

function trendOf(points: AgentMetricPoint[], metric: Metric): number[] {
  const size = Math.max(1, Math.ceil(points.length / TREND_POINTS));
  const trend: number[] = [];
  for (let i = 0; i < points.length; i += size) {
    const bucket = points.slice(i, i + size);
    trend.push(bucket.reduce((sum, point) => sum + point[metric], 0) / bucket.length);
  }
  return trend;
}

const amount = (used: number, total: number, unit: string) =>
  `${Math.round(used)} / ${Math.round(total)} ${unit}`;

/** How hard the device is working: the last hour of CPU, memory and storage, each opening the specs. */
export function AgentVitals({ agentId, base }: { agentId: string; base: string }) {
  const query = useQuery({
    ...agentQueries.metrics(agentId, HOURS),
    refetchInterval: REFRESH_MS,
  });
  if (query.isPending) return <div className="h-36" />;
  const points = (query.data as AgentMetricsResponse | undefined)?.points ?? [];
  if (points.length === 0) return null;
  const now = points[points.length - 1];

  const tile = (label: string, metric: Metric, hue: string, detail?: ReactNode) => {
    const value = `${Math.round(now[metric])}%`;
    return (
      <Link
        to={`${base}/agent?tab=specs`}
        aria-label={`${label} ${value}: open specs`}
        className="block min-w-0 rounded-xl outline-none transition-colors hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-ring/50"
      >
        <StatCard
          label={label}
          value={value}
          delta={detail}
          trend={trendOf(points, metric)}
          trendMax={100}
          hue={hue}
        />
      </Link>
    );
  };

  return (
    <div
      role="group"
      aria-label="Resource use, last hour"
      className="grid grid-cols-2 gap-3 max-lg:[&>:nth-child(3):last-child]:col-span-2 sm:gap-5 lg:grid-cols-3"
    >
      {tile("CPU", "cpu_pct", "text-metric-cpu")}
      {now.mem_total_mb > 0
        ? tile(
            "Memory",
            "mem_pct",
            "text-metric-memory",
            amount(now.mem_used_mb / 1024, now.mem_total_mb / 1024, "GB"),
          )
        : null}
      {now.disk_total_gb > 0
        ? tile(
            "Storage",
            "disk_pct",
            "text-metric-disk",
            amount(now.disk_used_gb, now.disk_total_gb, "GB"),
          )
        : null}
    </div>
  );
}
