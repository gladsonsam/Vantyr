import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ActivityEvent,
  AgentSessionEvent,
  AlertRuleEvent,
  KeySession,
  UrlVisit,
  WindowEvent,
  WsEvent,
} from "@/api/types";
import { useAgents } from "@/app/providers/useAgents";
import { useWsBus } from "@/app/providers/useWsEvent";
import type { TabKey } from "@/features/agent-detail/lib/agentTabNav";
import { api } from "@/api";
import {
  aggregateSessions,
  attachAlertEventsToSessions,
  type Session,
  type SessionAlertEvent,
} from "./sessionAggregator";
import { parseTimestamp } from "@/lib/utils";

/**
 * Hard cap on retained raw rows per stream (windows/urls/keys/alerts). Load-more appends older
 * pages; once a stream reaches this many rows we stop fetching more of it so memory stays bounded
 * (was: unbounded 750×4 rows per page concatenated forever).
 */
const MAX_RETAINED_ROWS_PER_STREAM = 750 * 8;

const REFRESH_EVENTS = new Set<WsEvent["event"]>([
  "window_focus",
  "url",
  "keys",
  "afk",
  "active",
  "alert_rule_match",
  "agent_connected",
  "agent_disconnected",
]);

/** The connection log is fleet-wide and newest first; this is the most one request may ask for. */
const CONNECTIONS_LIMIT = 1000;
/** A window that stays in front sends nothing, so its time is brought up to date this often. */
const TICK_MS = 60_000;

const NO_OFFSETS = { windows: 0, urls: 0, keys: 0, alerts: 0, activity: 0 };
const ALL_HAVE_MORE = { windows: true, urls: true, keys: true, alerts: true, activity: true };

/** Whether the idle reports loaded so far start later than the windows they explain. */
function activityLagsWindows(activity: ActivityEvent[], windows: WindowEvent[]): boolean {
  const oldestReport = activity[activity.length - 1]?.ts;
  const oldestWindow = windows[windows.length - 1]?.ts;
  return Boolean(
    oldestReport && oldestWindow && Date.parse(oldestReport) > Date.parse(oldestWindow),
  );
}

/**
 * Runs one activity load with its loading indicator. Returns a canceler so a
 * superseding activation (or unmount) drops the late result instead of
 * flashing it.
 */
function startActivityLoad(
  load: () => Promise<unknown>,
  setLoading: (loading: boolean) => void,
): () => void {
  let cancelled = false;
  setLoading(true);
  void load().then(
    () => {
      if (!cancelled) setLoading(false);
    },
    (err) => {
      console.error("Failed to load activity data:", err);
      if (!cancelled) setLoading(false);
    },
  );
  return () => {
    cancelled = true;
  };
}

/**
 * Loads merged timeline sessions when the Live / Activity tabs are active,
 * and debounces refreshes on relevant agent WebSocket events.
 */
export function useAgentActivitySessions(agentId: string, activeTab: TabKey) {
  const wsBus = useWsBus();
  const { agents } = useAgents();
  const agent = agents[agentId];
  const online = agent?.online;
  const lastDisconnectedAt =
    parseTimestamp(agent?.last_disconnected_at ?? undefined)?.getTime() ?? null;
  const [sessions, setSessions] = useState<Session[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [hasMoreOlder, setHasMoreOlder] = useState(false);
  const refreshDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const activeTabRef = useRef(activeTab);
  // Monotonic token to cancel stale in-flight loads (e.g. after switching agents) so late
  // responses don't land their pages in the shared `rawRef`.
  const loadTokenRef = useRef(0);

  useEffect(() => {
    activeTabRef.current = activeTab;
  }, [activeTab]);

  // Keep raw pages in refs so we can recompute sessions on load-more without
  // triggering intermediate rerenders for each dataset.
  const rawRef = useRef<{
    windows: WindowEvent[];
    urls: UrlVisit[];
    keys: KeySession[];
    alerts: AlertRuleEvent[];
    activity: ActivityEvent[];
    connections: AgentSessionEvent[];
    pageSize: number;
    offsets: { windows: number; urls: number; keys: number; alerts: number; activity: number };
    hasMore: { windows: boolean; urls: boolean; keys: boolean; alerts: boolean; activity: boolean };
  }>({
    windows: [],
    urls: [],
    keys: [],
    alerts: [],
    activity: [],
    connections: [],
    pageSize: 750,
    offsets: { ...NO_OFFSETS },
    hasMore: { ...ALL_HAVE_MORE },
  });

  const recomputeSessions = useCallback(() => {
    const { windows, urls, keys, alerts, activity, connections } = rawRef.current;

    const windowRows = windows
      .map((row: WindowEvent) => ({
        id: row.hwnd,
        window_title: row.title ?? "",
        exe_name: row.app ?? "",
        app_display: row.app_display ?? row.app ?? "",
        timestamp: row.ts,
        user: row.user ?? null,
      }))
      .filter((row) => parseTimestamp(row.timestamp));

    const urlRows = urls
      .map((row: UrlVisit) => ({
        id: row.id ?? 0,
        url: row.url ?? "",
        browser: row.browser ?? "",
        timestamp: row.ts ?? "",
        user: row.user ?? null,
      }))
      .filter((row) => parseTimestamp(row.timestamp));

    const keyRows = keys
      .map((row: KeySession, index) => ({
        // The endpoint sends no id, so its place in this answer tells batches apart.
        id: index + 1,
        window_title: row.window_title ?? "",
        exe_name: row.app ?? "",
        app_display: row.app_display ?? row.app ?? "",
        keys: row.text ?? "",
        timestamp: row.updated_at || row.started_at || "",
        user: row.user ?? null,
      }))
      .filter((row) => parseTimestamp(row.timestamp));

    let alertEvents: SessionAlertEvent[];
    try {
      alertEvents = (alerts ?? []).map((row: AlertRuleEvent) => ({
        id: Number(row.id ?? 0),
        rule_name: String(row.rule_name ?? ""),
        channel: String(row.channel ?? ""),
        snippet: String(row.snippet ?? ""),
        created_at: String(row.created_at ?? ""),
        has_screenshot: Boolean(row.has_screenshot),
        screenshot_requested: Boolean(row.screenshot_requested),
      }));
    } catch {
      alertEvents = [];
    }

    const aggregated = attachAlertEventsToSessions(
      aggregateSessions({
        windows: windowRows,
        urls: urlRows,
        keystrokes: keyRows,
        activity: activity.map((row) => ({ type: row.event_type, at: Date.parse(row.ts) })),
        connections: connections.map((row) => ({
          from: Date.parse(row.connected_at),
          to: row.disconnected_at ? Date.parse(row.disconnected_at) : null,
        })),
        online,
        lastDisconnectedAt,
      }),
      alertEvents,
    );
    setSessions(aggregated.map((s) => ({ ...s, agentId })));

    const h = rawRef.current.hasMore;
    setHasMoreOlder(
      h.windows ||
        h.urls ||
        h.keys ||
        h.alerts ||
        (h.activity && activityLagsWindows(activity, windows)),
    );
  }, [agentId, online, lastDisconnectedAt]);

  const loadFirstPage = useCallback(async () => {
    const token = ++loadTokenRef.current;
    const pageSize = rawRef.current.pageSize;
    rawRef.current.offsets = { ...NO_OFFSETS };
    rawRef.current.hasMore = { ...ALL_HAVE_MORE };

    const [windowsRes, urlsRes, keysRes, alertsRes, activityRes, connectionsRes] =
      await Promise.allSettled([
        api.windows(agentId, { limit: pageSize, offset: 0 }),
        api.urls(agentId, { limit: pageSize, offset: 0 }),
        api.keys(agentId, { limit: pageSize, offset: 0 }),
        api.agentAlertRuleEvents(agentId, { limit: pageSize, offset: 0 }),
        api.activity(agentId, { limit: pageSize, offset: 0 }),
        api.agentSessionsAll({ limit: CONNECTIONS_LIMIT, agentId }),
      ]);

    // A newer load (or agent switch) superseded this one — drop these results.
    if (token !== loadTokenRef.current) return;

    const windows = windowsRes.status === "fulfilled" ? windowsRes.value.rows : [];
    const urls = urlsRes.status === "fulfilled" ? urlsRes.value.rows : [];
    const keys = keysRes.status === "fulfilled" ? keysRes.value.rows : [];
    const alerts = alertsRes.status === "fulfilled" ? alertsRes.value.rows : [];
    const activity = activityRes.status === "fulfilled" ? activityRes.value.rows : [];
    const connections = connectionsRes.status === "fulfilled" ? connectionsRes.value.rows : [];

    rawRef.current.windows = windows;
    rawRef.current.urls = urls;
    rawRef.current.keys = keys;
    rawRef.current.alerts = alerts;
    rawRef.current.activity = activity;
    rawRef.current.connections = connections.filter((row) => row.agent_id === agentId);

    rawRef.current.hasMore.windows = windows.length >= pageSize;
    rawRef.current.hasMore.urls = urls.length >= pageSize;
    rawRef.current.hasMore.keys = keys.length >= pageSize;
    rawRef.current.hasMore.alerts = alerts.length >= pageSize;
    rawRef.current.hasMore.activity = activity.length >= pageSize;

    recomputeSessions();
  }, [agentId, recomputeSessions]);

  const loadMoreOlderActivity = useCallback(async () => {
    if (loadingMore) return;
    const pageSize = rawRef.current.pageSize;
    const h = rawRef.current.hasMore;
    if (!h.windows && !h.urls && !h.keys && !h.alerts && !h.activity) {
      setHasMoreOlder(false);
      return;
    }
    setLoadingMore(true);
    const token = loadTokenRef.current;
    try {
      const nextOffsets = rawRef.current.offsets;
      const next = {
        windows: h.windows ? nextOffsets.windows + pageSize : nextOffsets.windows,
        urls: h.urls ? nextOffsets.urls + pageSize : nextOffsets.urls,
        keys: h.keys ? nextOffsets.keys + pageSize : nextOffsets.keys,
        alerts: h.alerts ? nextOffsets.alerts + pageSize : nextOffsets.alerts,
        activity: h.activity ? nextOffsets.activity + pageSize : nextOffsets.activity,
      };

      const [windowsRes, urlsRes, keysRes, alertsRes, activityRes] = await Promise.allSettled([
        h.windows
          ? api.windows(agentId, { limit: pageSize, offset: next.windows })
          : Promise.resolve({ rows: [] }),
        h.urls
          ? api.urls(agentId, { limit: pageSize, offset: next.urls })
          : Promise.resolve({ rows: [] }),
        h.keys
          ? api.keys(agentId, { limit: pageSize, offset: next.keys })
          : Promise.resolve({ rows: [] }),
        h.alerts
          ? api.agentAlertRuleEvents(agentId, { limit: pageSize, offset: next.alerts })
          : Promise.resolve({ rows: [] }),
        h.activity
          ? api.activity(agentId, { limit: pageSize, offset: next.activity })
          : Promise.resolve({ rows: [] }),
      ]);

      // Agent switched (or a fresh first-page load started) mid-request — discard this page.
      if (token !== loadTokenRef.current) return;

      const winRows = windowsRes.status === "fulfilled" ? windowsRes.value.rows : [];
      const urlRows = urlsRes.status === "fulfilled" ? urlsRes.value.rows : [];
      const keyRows = keysRes.status === "fulfilled" ? keysRes.value.rows : [];
      const alertRows = alertsRes.status === "fulfilled" ? alertsRes.value.rows : [];
      const activityRows = activityRes.status === "fulfilled" ? activityRes.value.rows : [];

      // Stop retaining a stream once it hits the cap so memory can't grow without bound.
      const atCap = (len: number) => len >= MAX_RETAINED_ROWS_PER_STREAM;
      if (h.windows) {
        rawRef.current.windows = rawRef.current.windows.concat(winRows);
        rawRef.current.offsets.windows = next.windows;
        rawRef.current.hasMore.windows =
          winRows.length >= pageSize && !atCap(rawRef.current.windows.length);
      }
      if (h.urls) {
        rawRef.current.urls = rawRef.current.urls.concat(urlRows);
        rawRef.current.offsets.urls = next.urls;
        rawRef.current.hasMore.urls =
          urlRows.length >= pageSize && !atCap(rawRef.current.urls.length);
      }
      if (h.keys) {
        rawRef.current.keys = rawRef.current.keys.concat(keyRows);
        rawRef.current.offsets.keys = next.keys;
        rawRef.current.hasMore.keys =
          keyRows.length >= pageSize && !atCap(rawRef.current.keys.length);
      }
      if (h.alerts) {
        rawRef.current.alerts = rawRef.current.alerts.concat(alertRows);
        rawRef.current.offsets.alerts = next.alerts;
        rawRef.current.hasMore.alerts =
          alertRows.length >= pageSize && !atCap(rawRef.current.alerts.length);
      }
      if (h.activity) {
        rawRef.current.activity = rawRef.current.activity.concat(activityRows);
        rawRef.current.offsets.activity = next.activity;
        rawRef.current.hasMore.activity =
          activityRows.length >= pageSize && !atCap(rawRef.current.activity.length);
      }

      recomputeSessions();
    } finally {
      setLoadingMore(false);
    }
  }, [agentId, loadingMore, recomputeSessions]);

  const loadActivityData = useCallback(() => {
    startActivityLoad(loadFirstPage, setLoading);
  }, [loadFirstPage]);

  // On agent change, invalidate any in-flight loads and drop the previous agent's pages so a
  // late response can't repopulate `rawRef` for the agent we just left.
  useEffect(() => {
    loadTokenRef.current++;
    rawRef.current.windows = [];
    rawRef.current.urls = [];
    rawRef.current.keys = [];
    rawRef.current.alerts = [];
    rawRef.current.activity = [];
    rawRef.current.connections = [];
    rawRef.current.offsets = { ...NO_OFFSETS };
    rawRef.current.hasMore = { ...ALL_HAVE_MORE };
  }, [agentId]);

  useEffect(() => {
    if (activeTab === "activity") {
      return startActivityLoad(loadFirstPage, setLoading);
    }
  }, [activeTab, loadFirstPage]);

  useEffect(() => {
    if (activeTab !== "activity" || !online) return;
    const timer = setInterval(() => {
      if (rawRef.current.windows.length > 0) recomputeSessions();
    }, TICK_MS);
    return () => clearInterval(timer);
  }, [activeTab, online, recomputeSessions]);

  useEffect(() => {
    if (activeTab !== "activity") return;
    const onWsEvent = (detail: WsEvent) => {
      if (!("agent_id" in detail) || detail.agent_id !== agentId) return;
      if (!REFRESH_EVENTS.has(detail.event)) return;
      if (activeTabRef.current !== "activity") return;

      if (refreshDebounceRef.current) {
        clearTimeout(refreshDebounceRef.current);
      }
      refreshDebounceRef.current = setTimeout(() => {
        void loadActivityData();
      }, 500);
    };

    const unsubscribe = wsBus.subscribe(onWsEvent);
    return () => {
      unsubscribe();
      if (refreshDebounceRef.current) {
        clearTimeout(refreshDebounceRef.current);
        refreshDebounceRef.current = null;
      }
    };
  }, [activeTab, agentId, loadActivityData, wsBus]);

  return { sessions, loading, loadingMore, hasMoreOlder, loadMoreOlderActivity, loadActivityData };
}
