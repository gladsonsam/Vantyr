import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { auditQueries } from "@/api/queries/audit";
import { ruleQueries } from "@/api/queries/rules";
import {
  FEED_LIMIT,
  FEED_PAGE,
  feedRows,
  toAlertEvents,
  toBlockEvents,
  toScriptEvents,
  toSessionEvents,
  type EventFilter,
} from "../lib/globalEvents";

const AUTO_REFRESH_MS = 30_000;

/** The four event feeds, merged newest first and filtered to one kind; a feed that failed is named, not silently left out. */
export function useGlobalEvents(filter: EventFilter, autoRefresh: boolean) {
  const refetchInterval = autoRefresh ? AUTO_REFRESH_MS : false;
  const alertQuery = useQuery({
    ...ruleQueries.alertEventsAll(FEED_PAGE),
    select: toAlertEvents,
    refetchInterval,
  });
  const blockQuery = useQuery({
    ...ruleQueries.appBlockEventsAll(FEED_PAGE),
    select: toBlockEvents,
    refetchInterval,
  });
  const scriptQuery = useQuery({
    ...ruleQueries.scheduledScriptEventsAll(FEED_PAGE),
    select: toScriptEvents,
    refetchInterval,
  });
  const sessionQuery = useQuery({
    ...auditQueries.agentSessions(FEED_PAGE),
    select: toSessionEvents,
    refetchInterval,
  });
  const alertEvents = feedRows(alertQuery);
  const blockEvents = feedRows(blockQuery);
  const scriptEvents = feedRows(scriptQuery);
  const sessionEvents = feedRows(sessionQuery);

  const failed = [
    { name: "alerts", failed: alertQuery.isError },
    { name: "app blocks", failed: blockQuery.isError },
    { name: "scripts", failed: scriptQuery.isError },
    { name: "connections", failed: sessionQuery.isError },
  ].filter((f) => f.failed);

  // The events to list, newest first. Each feed returns only its newest rows; `capped` says when one is full.
  const { events, capped } = useMemo(() => {
    const kinds = {
      alerts: alertEvents,
      appblock: blockEvents,
      scripts: scriptEvents,
      connections: sessionEvents,
    };
    const feeds = filter === "all" ? Object.values(kinds) : [kinds[filter]];
    return {
      events: feeds.flat().sort((a, b) => b.time.localeCompare(a.time)),
      capped: feeds.some((feed) => feed.length >= FEED_LIMIT),
    };
  }, [filter, alertEvents, blockEvents, scriptEvents, sessionEvents]);

  const refresh = () => {
    void alertQuery.refetch();
    void blockQuery.refetch();
    void scriptQuery.refetch();
    void sessionQuery.refetch();
  };

  return {
    events,
    capped,
    failedFeeds: failed.map((f) => f.name),
    allFailed: failed.length === 4,
    loading:
      alertQuery.isFetching ||
      blockQuery.isFetching ||
      scriptQuery.isFetching ||
      sessionQuery.isFetching,
    firstLoad:
      alertQuery.isPending ||
      blockQuery.isPending ||
      scriptQuery.isPending ||
      sessionQuery.isPending,
    refresh,
  };
}
