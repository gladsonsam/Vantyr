import { useState, type ReactNode } from "react";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import type { StatsRange } from "@/features/network/runtime/types";
import { useProxyStatsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { LookupStats } from "../LookupStats";

/** This device's requests through the proxy over a chosen range. */
export function ProxyStatsCard({ deviceId, action }: { deviceId: string; action?: ReactNode }) {
  const [range, setRange] = useState<StatsRange>("24h");
  const query = useProxyStatsQuery({ deviceId, range });
  if (query.isError)
    return <LoadFailedCard message="Couldn’t load requests" onRetry={() => void query.refetch()} />;
  if (query.data?.state === "unavailable") return null;
  const stats = query.data?.data;
  const inspected =
    stats && stats.observations > 0 ? Math.round((stats.inspected / stats.observations) * 100) : 0;
  return (
    <LookupStats
      title="Requests"
      noun="requests"
      range={range}
      onRange={setRange}
      action={action}
      extra={inspected > 0 ? { label: "HTTPS inspected", value: `${inspected}%` } : undefined}
      figures={
        stats
          ? {
              total: stats.observations,
              allowed: stats.observations - stats.blockedObservations,
              blocked: stats.blockedObservations,
              series: stats.series,
              window: stats.window,
              top: stats.topHosts,
              topBlocked: stats.topBlocked,
            }
          : null
      }
    />
  );
}
