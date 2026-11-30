import { useInfiniteQuery, useQuery, type InfiniteData } from "@tanstack/react-query";
import { networkKeys } from "@/api/queries/network";
import { useNetworkRuntime } from "@/features/network/runtime/NetworkRuntimeSource";
import { keepPreviousWithinScope } from "@/features/network/runtime/useRuntimeQueries";
import type {
  Availability,
  ProxyCounts,
  ProxyHistoryPage,
  ProxyHistoryQuery,
} from "@/features/network/runtime/types";

type Filters = Omit<ProxyHistoryQuery, "cursor">;

/**
 * Proxy request history, a page at a time by following each page's cursor. The runtime scope (source
 * kind and household) is part of the key, so one household's rows and cursors never appear under another.
 */
export function useProxyHistory(query: Filters, live = false) {
  const runtime = useNetworkRuntime();
  return useInfiniteQuery({
    queryKey: [
      ...networkKeys.all,
      "runtime",
      runtime.scope,
      "proxy-history",
      query,
      live ? "live" : "browse",
    ] as const,
    refetchInterval: live ? 5000 : false,
    maxPages: live ? 1 : undefined,
    placeholderData: live
      ? undefined
      : keepPreviousWithinScope<InfiniteData<Availability<ProxyHistoryPage>, string | undefined>>(
          runtime.scope,
        ),
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam }) => runtime.proxyHistory({ ...query, cursor: pageParam }),
    getNextPageParam: (last) =>
      !live && last.state === "ready" ? (last.data.nextCursor ?? undefined) : undefined,
  });
}

export function useProxyCounts(query: Omit<Filters, "limit">, live = false) {
  const runtime = useNetworkRuntime();
  return useQuery({
    queryKey: [...networkKeys.all, "runtime", runtime.scope, "proxy-counts", query] as const,
    placeholderData: keepPreviousWithinScope<Availability<ProxyCounts>>(runtime.scope),
    queryFn: () => runtime.proxyCounts(query),
    refetchInterval: live ? 5000 : false,
  });
}
