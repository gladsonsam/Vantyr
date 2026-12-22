import { hasLiveDnsCacheClear, isDnsCacheClearRequestLive } from "@/api/dnsCacheClear";
import { useDnsCacheClearRequest, useDnsStatus } from "@/api/queries/dnsManagement";
import { useRerenderAt } from "@/features/network/lib/useRerenderAt";

export type CacheClear =
  | { state: "idle" | "clearing" }
  /** The request ran out before any gateway said it was done. */
  | { state: "unconfirmed" }
  | { state: "cleared"; at: string };

/** Follows the last cache clear until a gateway says it is done, or its time runs out. */
export function useCacheClear(householdId: string): CacheClear {
  const status = useDnsStatus(householdId, { pollCacheClear: true });
  const request = useDnsCacheClearRequest(householdId);
  const clears = (status.data?.gateways ?? []).flatMap((g) =>
    g.cache_clear ? [g.cache_clear] : [],
  );
  // When a clear expires, fetch once more so an answer that arrived just before is not missed.
  const refetch = status.refetch;
  useRerenderAt([request?.expires_at, ...clears.map((c) => c.expires_at)], () => void refetch());
  const done = clears.find(
    (c) => c.acked_at && (!request || c.clear_seq === request.clear_seq),
  )?.acked_at;
  if (done) return { state: "cleared", at: done };
  if (isDnsCacheClearRequestLive(request) || hasLiveDnsCacheClear(status.data))
    return { state: "clearing" };
  return { state: request ? "unconfirmed" : "idle" };
}
