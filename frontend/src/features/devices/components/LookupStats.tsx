import type { ReactNode } from "react";
import { SectionCard } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import type { DomainCount, StatsRange, StatsWindow } from "@/features/network/runtime/types";
import { cn } from "@/lib/utils";
import { QueryChart, type ChartSeries } from "./dns/QueryChart";
import { StatsWindowNote } from "./dns/StatsWindowNote";
import { TopDomains } from "./dns/TopDomains";

const RANGES: { value: StatsRange; label: string }[] = [
  { value: "24h", label: "24 hours" },
  { value: "7d", label: "7 days" },
  { value: "30d", label: "30 days" },
];

export interface LookupFigures {
  total: number;
  allowed: number;
  blocked: number;
  series: ChartSeries;
  window?: StatsWindow;
  top: DomainCount[];
  topBlocked: DomainCount[];
}

function Figure({ label, value, tone }: { label: string; value: string; tone?: string }) {
  return (
    <div>
      <dt className="text-sm text-muted-foreground">{label}</dt>
      <dd className={cn("text-2xl font-semibold tracking-tight tabular-nums", tone)}>{value}</dd>
    </div>
  );
}

/** How much a device asked for over a range, how much was blocked, and which names lead both lists. */
export function LookupStats({
  title,
  noun,
  range,
  onRange,
  figures,
  extra,
  action,
}: {
  title: string;
  /** What is counted, in the plural: "lookups", "requests". */
  noun: string;
  range: StatsRange;
  onRange: (range: StatsRange) => void;
  /** Absent while loading. */
  figures: LookupFigures | null;
  /** One more figure beside the usual ones. */
  extra?: { label: string; value: string };
  action?: ReactNode;
}) {
  return (
    <SectionCard
      title={title}
      action={
        <>
          {action}
          <SegmentToggle label="Time range" value={range} onChange={onRange} options={RANGES} />
        </>
      }
      bodyClassName="space-y-6"
    >
      {figures ? (
        <>
          <dl className="flex flex-wrap gap-x-12 gap-y-4">
            <Figure label="Allowed" value={figures.allowed.toLocaleString()} />
            <Figure
              label="Blocked"
              value={figures.blocked.toLocaleString()}
              tone={figures.blocked > 0 ? "text-destructive" : undefined}
            />
            {extra ? <Figure label={extra.label} value={extra.value} /> : null}
          </dl>
          {figures.total > 0 ? (
            <>
              <QueryChart series={figures.series} noun={noun} window={figures.window} />
              <StatsWindowNote window={figures.window} />
              <div className="grid gap-x-10 gap-y-6 lg:grid-cols-2">
                <TopDomains title="Most used" rows={figures.top} tone="neutral" />
                <TopDomains title="Most blocked" rows={figures.topBlocked} tone="blocked" />
              </div>
            </>
          ) : null}
        </>
      ) : (
        <div className="h-52" />
      )}
    </SectionCard>
  );
}
