import { useMemo } from "react";
import { useInfiniteQuery, type InfiniteData } from "@tanstack/react-query";
import { networkKeys } from "@/api/queries/network";
import { useNetworkRuntime } from "@/features/network/runtime/NetworkRuntimeSource";
import { keepPreviousWithinScope } from "@/features/network/runtime/useRuntimeQueries";
import type { EventsPage, EventsQuery, Availability } from "@/features/network/runtime/types";

const LIVE_MS = 3000;

type Pages = InfiniteData<Availability<EventsPage>, string | undefined>;

/**
 * The household activity list, loaded a page at a time by following each page's `nextCursor`.
 * Changing any filter changes the key, so the list restarts from the newest row. While `live`, every
 * loaded page is read again from the top, so new rows push the others down without leaving a gap.
 */
export function useActivityEvents(query: Omit<EventsQuery, "cursor">, live = false) {
  const runtime = useNetworkRuntime();
  const queryKey = useMemo(
    () => [...networkKeys.all, "runtime", runtime.scope, "events-list", query] as const,
    [runtime.scope, query],
  );
  return useInfiniteQuery({
    // The runtime's scope (source kind + household) is part of the key: an old household's rows,
    // totals and cursors can never appear, or be continued, under another.
    queryKey,
    placeholderData: keepPreviousWithinScope<Pages>(runtime.scope),
    // Each loaded page is one more request, so a long list is read again less often.
    refetchInterval: live
      ? (list) => LIVE_MS * Math.max(1, list.state.data?.pages.length ?? 1)
      : false,
    // A paused list stays exactly as it was.
    refetchOnWindowFocus: live,
    refetchOnReconnect: live,
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam }) => runtime.events({ ...query, cursor: pageParam }),
    getNextPageParam: (last) =>
      last.state === "ready" && last.data.hasMore && last.data.nextCursor
        ? last.data.nextCursor
        : undefined,
  });
}
