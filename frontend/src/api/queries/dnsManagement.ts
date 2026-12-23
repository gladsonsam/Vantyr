import {
  queryOptions,
  skipToken,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { api, sanitizeDnsReportersResponse } from "@/api";
import type { DnsCacheClearResult, DnsManagementPatchBody } from "@/api/types";
import { hasLiveDnsCacheClear, isDnsCacheClearRequestLive } from "@/api/dnsCacheClear";
import { networkKeys } from "./network";

export const dnsKeys = {
  root: (household: string) => [...networkKeys.all, household, "dns"] as const,
  management: (household: string) => [...dnsKeys.root(household), "management"] as const,
  status: (household: string) => [...dnsKeys.root(household), "status"] as const,
  reporters: (household: string) => [...dnsKeys.root(household), "reporters"] as const,
  reportedStats: (household: string) => [...dnsKeys.root(household), "reported-stats"] as const,
  /** The latest cache clear this session queued for the household (the POST result). */
  clearRequest: (household: string) => [...dnsKeys.root(household), "clear-request"] as const,
};

export const dnsQueries = {
  management: (household: string) =>
    queryOptions({
      queryKey: dnsKeys.management(household),
      queryFn: () => api.dnsManagement(household),
    }),
  status: (household: string) =>
    queryOptions({
      queryKey: dnsKeys.status(household),
      queryFn: () => api.dnsStatus(household),
    }),
  // The route is new: a 404 or a malformed body is an answer ("not available"), not a page failure.
  reporters: (household: string) =>
    queryOptions({
      queryKey: dnsKeys.reporters(household),
      queryFn: async () => {
        const clean = sanitizeDnsReportersResponse(await api.dnsReporters(household));
        if (!clean) throw new Error("Reporting status unavailable");
        return clean;
      },
      retry: false,
      staleTime: 30_000,
      refetchInterval: 30_000,
    }),
  // Only for `last_ingest_at`, which is kept distinct from reporter timestamps.
  reportedStats: (household: string) =>
    queryOptions({
      queryKey: dnsKeys.reportedStats(household),
      queryFn: () => api.dnsStats(household),
      retry: false,
      staleTime: 30_000,
    }),
};

/** Reporter rows the server holds, polled like the other DNS status reads. */
export function useDnsReporters(household: string) {
  return useQuery(dnsQueries.reporters(household));
}

/** The newest reported query receipt time, when the stats response carries one. */
export function useDnsReportedStats(household: string) {
  return useQuery(dnsQueries.reportedStats(household));
}

/** Desired DNS config + delivery + supported features. Requires `network_admin`. */
export function useDnsManagement(household: string, opts?: { enabled?: boolean }) {
  return useQuery({ ...dnsQueries.management(household), enabled: opts?.enabled ?? true });
}

/** Reported worker status (`network_admin` or `network_events`). */
export function useDnsStatus(
  household: string,
  opts?: { enabled?: boolean; pollCacheClear?: boolean },
) {
  const queryClient = useQueryClient();
  return useQuery({
    ...dnsQueries.status(household),
    enabled: opts?.enabled ?? true,
    // Keep looking every few seconds while a clear could still be acknowledged: from the moment it is
    // queued (before any gateway has pulled it, so no gateway row exists yet) until its token expires,
    // and while any gateway reports an unacknowledged, unexpired one. One acknowledgement does not stop
    // it: other gateways may still be offline, and the full target set is not known.
    refetchInterval: opts?.pollCacheClear
      ? (query) =>
          isDnsCacheClearRequestLive(
            queryClient.getQueryData<DnsCacheClearResult>(dnsKeys.clearRequest(household)),
          ) || hasLiveDnsCacheClear(query.state.data)
            ? CLEAR_POLL_MS
            : false
      : false,
  });
}

/**
 * The cache clear queued from this browser session for the household, or undefined. It lives in the
 * query cache under the household's key, so it never crosses households and is dropped with the cache
 * when the account changes. It is the server's token, not evidence that any gateway received it.
 */
export function useDnsCacheClearRequest(household: string): DnsCacheClearResult | undefined {
  return useQuery<DnsCacheClearResult>({
    queryKey: dnsKeys.clearRequest(household),
    queryFn: skipToken,
    staleTime: Infinity,
    gcTime: Infinity,
  }).data;
}

const CLEAR_POLL_MS = 5_000;

/** Atomic PATCH of the desired config. Variables are the exact request body. */
export function usePatchDnsManagement(household: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (body: DnsManagementPatchBody) => api.dnsManagementPatch(household, body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: dnsKeys.root(household) }),
  });
}

/** Queues a cache clear for the saved config version (the variable). `created: false` is an existing token. */
export function useClearDnsCache(household: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (expectedConfigVersion: number) =>
      api.dnsCacheClear(household, expectedConfigVersion),
    onSuccess: (result) => {
      // Also for `created: false`: that is the existing live token, and it is the one to follow.
      queryClient.setQueryData(dnsKeys.clearRequest(household), result);
      return queryClient.invalidateQueries({ queryKey: dnsKeys.status(household) });
    },
  });
}

/** Manual refresh of one list. Variable is the source id. A repeat inside the cooldown resolves with `created: false`. */
export function useRefreshDnsList(household: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (sourceId: string) => api.dnsListRefresh(household, sourceId),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: dnsKeys.root(household) }),
  });
}
