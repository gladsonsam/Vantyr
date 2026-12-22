import { useState, type ReactNode } from "react";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import type { StatsRange } from "@/features/network/runtime/types";
import { useDnsStatsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { LookupStats } from "../LookupStats";

/** This device's DNS lookups over a chosen range. */
export function QueriesCard({ deviceId, action }: { deviceId: string; action?: ReactNode }) {
  const [range, setRange] = useState<StatsRange>("24h");
  const query = useDnsStatsQuery({ deviceId, range });
  if (query.isError)
    return <LoadFailedCard message="Couldn’t load lookups" onRetry={() => void query.refetch()} />;
  if (query.data?.state === "unavailable") return null;
  const stats = query.data?.data;
  return (
    <LookupStats
      title="Lookups"
      noun="lookups"
      range={range}
      onRange={setRange}
      action={action}
      figures={
        stats
          ? {
              total: stats.observations,
              // The server's own totals; never derived from buckets.
              allowed: stats.allowed ?? stats.observations - stats.blockedObservations,
              blocked: stats.blockedObservations,
              series: stats.series,
              window: stats.window,
              top: stats.topDomains,
              topBlocked: stats.topBlocked,
            }
          : null
      }
    />
  );
}
