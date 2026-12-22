import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { agentQueries } from "@/api/queries/agents";
import type { AgentMetricPoint } from "@/api/types";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { Sparkline } from "@/components/common/Sparkline";
import { cn } from "@/lib/utils";

type RangeKey = "1h" | "6h" | "24h" | "7d";

const HOURS: Record<RangeKey, number> = { "1h": 1, "6h": 6, "24h": 24, "7d": 168 };

const RANGES: { value: RangeKey; label: string }[] = [
  { value: "1h", label: "1 hour" },
  { value: "6h", label: "6 hours" },
  { value: "24h", label: "24 hours" },
  { value: "7d", label: "7 days" },
];

const SERIES: {
  key: "cpu_pct" | "mem_pct" | "disk_pct";
  label: string;
  tone: string;
  amount: (p: AgentMetricPoint) => string;
}[] = [
  { key: "cpu_pct", label: "CPU", tone: "text-info", amount: () => "" },
  {
    key: "mem_pct",
    label: "Memory",
    tone: "text-violet-400",
    amount: (p) =>
      `${(p.mem_used_mb / 1024).toFixed(1)} of ${(p.mem_total_mb / 1024).toFixed(0)} GB`,
  },
  {
    key: "disk_pct",
    label: "Disk",
    tone: "text-success",
    amount: (p) => `${p.disk_used_gb.toFixed(0)} of ${p.disk_total_gb.toFixed(0)} GB`,
  },
];

/** CPU, memory and disk over time; the figure is the latest one we have. */
export function ResourceHistory({ agentId }: { agentId: string }) {
  const [range, setRange] = useState<RangeKey>("24h");
  const query = useQuery({
    ...agentQueries.metrics(agentId, HOURS[range]),
    // Keep this device's lines up while another range loads.
    placeholderData: (previous, previousQuery) =>
      previousQuery?.queryKey[1] === agentId ? previous : undefined,
  });
  if (query.isError)
    return (
      <ActionNotice
        title="Couldn’t load usage"
        action={<RetryButton onClick={() => void query.refetch()} />}
      />
    );
  const points = query.data?.points ?? [];
  const latest = points[points.length - 1];
  return (
    <SectionCard
      rows
      title="Usage"
      action={
        <SegmentToggle label="Time range" value={range} onChange={setRange} options={RANGES} />
      }
    >
      {latest ? (
        <div className="grid divide-border/50 max-lg:divide-y lg:grid-cols-3 lg:divide-x">
          {SERIES.map((s) => (
            <div key={s.key} className="min-w-0 px-5 pt-4 pb-5">
              <div className="flex items-baseline justify-between gap-3">
                <span className="text-sm text-muted-foreground">{s.label}</span>
                <span className="text-sm text-muted-foreground tabular-nums">
                  {s.amount(latest)}
                </span>
              </div>
              <div className="text-2xl font-semibold tracking-tight tabular-nums">
                {latest[s.key].toFixed(0)}%
              </div>
              <Sparkline
                values={points.map((p) => p[s.key])}
                max={100}
                className={cn("mt-3 h-16 w-full", s.tone)}
              />
            </div>
          ))}
        </div>
      ) : (
        <SectionEmpty>{query.isPending ? "Loading…" : "Nothing recorded"}</SectionEmpty>
      )}
    </SectionCard>
  );
}
