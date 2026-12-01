import { lazy, Suspense, useContext, useId, useMemo, useState, type ReactNode } from "react";
import { Link, useHref, useParams, useSearchParams } from "react-router-dom";
import { Activity, Pause, Play, RefreshCw, Search, SlidersHorizontal } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { isApiError } from "@/api";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { EmptyState } from "@/components/common/EmptyState";
import { useDeviceRows } from "@/features/devices/hooks/useDeviceRows";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { PageLoading } from "@/features/network/components/PageLoading";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useDebouncedCommit } from "@/features/network/lib/useDebouncedCommit";
import { createHttpRuntime } from "@/features/network/runtime/httpRuntime";
import {
  NetworkRuntimeContext,
  unavailableRuntime,
} from "@/features/network/runtime/NetworkRuntimeSource";
import { useDnsStatsQuery } from "@/features/network/runtime/useRuntimeQueries";
import type { Effect, NetworkEvent } from "@/features/network/runtime/types";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { ActivityRow } from "./ActivityRow";
import { eventDecision } from "./evidenceLib";
import { RetentionLine } from "./RetentionLine";
import { useActivityEvents, useResetActivityEvents } from "./useActivityEvents";

const DEVICE_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
type DeviceOption = { id: string; label: string; key: string };
function instant(value: string, end = false) {
  if (!value) return undefined;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return undefined;
  if (end) date.setSeconds(59, 999);
  return date.toISOString();
}

const WebRequests = lazy(() =>
  import("../proxy/ProxyHistoryPage").then((module) => ({ default: module.ProxyHistoryPage })),
);

function ActivityViews({
  home,
  scoped = false,
  children,
}: {
  home: string;
  scoped?: boolean;
  children: ReactNode;
}) {
  const [params] = useSearchParams();
  const web = params.get("view") === "web";
  return (
    <div className="space-y-5">
      <nav aria-label="Activity type" className="flex gap-5 border-b border-border pb-3 text-sm">
        <Link
          to="?source=dns"
          aria-current={!web ? "page" : undefined}
          className={
            !web ? "font-medium text-foreground" : "text-muted-foreground hover:text-foreground"
          }
        >
          DNS
        </Link>
        <Link
          to="?view=web"
          aria-current={web ? "page" : undefined}
          className={
            web ? "font-medium text-foreground" : "text-muted-foreground hover:text-foreground"
          }
        >
          Web requests
        </Link>
      </nav>
      {web ? (
        <Suspense fallback={<PageLoading />}>
          <WebRequests householdId={home} scoped={scoped} />
        </Suspense>
      ) : (
        children
      )}
    </div>
  );
}

export function NetworkActivityPage() {
  const home = useNetworkHousehold();
  const admin = useNetworkAdmin(home.id);
  return (
    <ActivityViews home={home.id} scoped={!admin}>
      <NetworkDnsActivity />
    </ActivityViews>
  );
}

function NetworkDnsActivity() {
  const { rows } = useDeviceRows();
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const href = useHref(`/network/activity/${household.id}`);
  const devices = useMemo(
    () =>
      rows
        .filter((row) => row.deviceId)
        .map((row) => ({ id: row.deviceId as string, label: row.label, key: row.key })),
    [rows],
  );
  return <ActivityContent deviceOptions={devices} scopedLink={isAdmin ? href : null} />;
}

export function ScopedActivityPage({ householdId }: { householdId: string }) {
  usePageHeader({ title: "Query log", description: "DNS requests from your network." });
  const inherited = useContext(NetworkRuntimeContext);
  const http = useMemo(() => createHttpRuntime(householdId), [householdId]);
  return (
    <NetworkRuntimeContext.Provider value={inherited !== unavailableRuntime ? inherited : http}>
      <div className="mx-auto w-full max-w-7xl">
        <ActivityViews home={householdId} scoped>
          <ActivityContent deviceOptions={null} scopedLink={null} scoped />
        </ActivityViews>
      </div>
    </NetworkRuntimeContext.Provider>
  );
}

export function ScopedActivityRoute() {
  const { householdId = "" } = useParams();
  return <ScopedActivityPage householdId={householdId} />;
}

function ActivityContent({
  deviceOptions,
  scopedLink,
  scoped = false,
}: {
  deviceOptions: DeviceOption[] | null;
  scopedLink: string | null;
  scoped?: boolean;
}) {
  const id = useId();
  const [params] = useSearchParams();
  const [live, setLive] = useState(false);
  const [decision, setDecision] = useState<"all" | Effect>(() => {
    const value = params.get("decision");
    return value === "deny" || value === "blocked"
      ? "deny"
      : value === "allow" || value === "allowed"
        ? "allow"
        : "all";
  });
  const [device, setDevice] = useState(() => params.get("device") ?? "all");
  const [draft, setDraft] = useState(() => params.get("q") ?? "");
  const [search, setSearch] = useState(draft);
  const commitSearch = useDebouncedCommit<string>(setSearch);
  const [fromValue, setFromValue] = useState("");
  const [toValue, setToValue] = useState("");
  const [pageSize, setPageSize] = useState("50");
  const from = instant(fromValue);
  const to = instant(toValue, true);
  const rangeProblem = from && to && from > to;
  const resetEvents = useResetActivityEvents();
  const query = useMemo(
    () => ({
      source: "dns" as const,
      grouping: "raw" as const,
      decision,
      deviceId: DEVICE_ID.test(device) ? device : undefined,
      search: search.trim() || undefined,
      from: rangeProblem || live ? undefined : from,
      to: rangeProblem || live ? undefined : to,
      limit: Number(pageSize),
    }),
    [decision, device, search, from, to, rangeProblem, live, pageSize],
  );
  const list = useActivityEvents(query, live);
  const stats = useDnsStatsQuery({ range: "24h" }, live);
  const refresh = () => {
    resetEvents();
    void stats.refetch();
  };
  const filtered = Boolean(
    [search, device !== "all", decision !== "all", fromValue, toValue].some(Boolean),
  );
  const clear = () => {
    setDraft("");
    setSearch("");
    setDevice("all");
    setDecision("all");
    setFromValue("");
    setToValue("");
  };
  const first = list.data?.pages[0];
  const events = loadedDnsEvents(list.data?.pages ?? [], decision);
  const counts = stats.data?.state === "ready" ? stats.data.data : undefined;
  const firstData = first?.state === "ready" ? first.data : undefined;
  const lastActivity = firstData?.lastIngestAt ?? counts?.lastIngestAt;
  const permissionDenied =
    scoped && !list.data && isApiError(list.error) && [401, 403, 404].includes(list.error.status);
  return (
    <div className="space-y-5">
      <ActivityLogHeader refresh={refresh} list={list} live={live} setLive={setLive} />

      {<ActivityLogStats counts={counts} />}

      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-52 flex-1">
          <Search
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            aria-label="Filter by domain"
            placeholder="Filter by domain…"
            className="pl-9"
            value={draft}
            maxLength={128}
            autoComplete="off"
            onChange={(event) => {
              setDraft(event.target.value);
              commitSearch(event.target.value);
            }}
          />
        </div>
        <Select value={decision} onValueChange={(value) => setDecision(value as "all" | Effect)}>
          <SelectTrigger className="w-44" aria-label="Query result">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">All queries</SelectItem>
            <SelectItem value="allow">Allowed</SelectItem>
            <SelectItem value="deny">Blocked</SelectItem>
          </SelectContent>
        </Select>
        <ActivityLogFilters
          deviceOptions={deviceOptions}
          device={device}
          setDevice={setDevice}
          id={id}
          fromValue={fromValue}
          live={live}
          setFromValue={setFromValue}
          toValue={toValue}
          setToValue={setToValue}
          rangeProblem={rangeProblem}
          pageSize={pageSize}
          setPageSize={setPageSize}
        />
        {filtered ? (
          <Button variant="ghost" onClick={clear}>
            Clear
          </Button>
        ) : null}
      </div>
      <ActivityLogSummary
        events={events}
        live={live}
        firstData={firstData}
        list={list}
        lastActivity={lastActivity}
      />
      {
        <ActivityLogResults
          permissionDenied={permissionDenied}
          list={list}
          refresh={refresh}
          first={first}
          events={events}
          filtered={filtered}
          clear={clear}
          scoped={scoped}
        />
      }
      {list.isError && list.data ? (
        <p role="alert" className="text-sm text-destructive">
          Couldn’t refresh. Showing the last received queries.{" "}
          <button type="button" onClick={refresh} className="underline underline-offset-4">
            Retry
          </button>
        </p>
      ) : null}
      {<LoadOlderQueries live={live} list={list} />}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-3 text-xs text-muted-foreground">
        {firstData ? <RetentionLine page={firstData} /> : <span>Query history</span>}
        {scopedLink ? (
          <Link to={scopedLink} className="underline-offset-4 hover:underline">
            Shareable events page
          </Link>
        ) : null}
      </div>
      <p className="text-xs text-muted-foreground">
        Client names come from local DNS or device inventory. Names and addresses don’t identify a
        person. Live queries can take a few seconds to arrive.
      </p>
    </div>
  );
}

function loadedDnsEvents(
  pages: NonNullable<ReturnType<typeof useActivityEvents>["data"]>["pages"],
  decision: "all" | Effect,
) {
  const seen = new Set<string>();
  const events: NetworkEvent[] = [];
  for (const page of pages) {
    if (page.state !== "ready") continue;
    for (const event of page.data.events) {
      if (seen.has(event.id) || (decision !== "all" && eventDecision(event) !== decision)) continue;
      seen.add(event.id);
      events.push(event);
    }
  }

  return events;
}

function ActivityLogHeader({
  refresh,
  list,
  live,
  setLive,
}: {
  refresh: () => void;
  list: import("@tanstack/react-query").UseInfiniteQueryResult<
    import("@tanstack/query-core").InfiniteData<
      import("@/features/network/runtime/types").Availability<
        import("@/features/network/runtime/types").EventsPage
      >,
      unknown
    >,
    Error
  >;
  live: boolean;
  setLive: import("react").Dispatch<import("react").SetStateAction<boolean>>;
}) {
  return (
    <SettingsPageHeader
      title="Query log"
      description="DNS requests from your network."
      actions={
        <div className="flex gap-2">
          <Button
            variant="outline"
            onClick={refresh}
            disabled={list.isFetching}
            aria-label="Refresh query log"
          >
            <RefreshCw
              className={
                list.isFetching ? "size-4 animate-spin motion-reduce:animate-none" : "size-4"
              }
            />
            Refresh
          </Button>
          <Button
            variant={live ? "default" : "outline"}
            aria-pressed={live}
            onClick={() => setLive(!live)}
          >
            {live ? <Pause className="size-4" /> : <Play className="size-4" />}
            {live ? "Pause live" : "Live"}
          </Button>
        </div>
      }
    />
  );
}

function ActivityLogStats({
  counts,
}: {
  counts: import("@/features/network/runtime/types").DnsStats | undefined;
}) {
  if (counts)
    return (
      <div className="flex flex-wrap items-center gap-x-6 gap-y-2 border-y border-border py-3 text-sm tabular-nums">
        <span className="text-xs text-muted-foreground">Last 24 hours</span>
        <span>
          <strong className="font-semibold">{counts.observations.toLocaleString()}</strong>{" "}
          <span className="text-muted-foreground">queries</span>
        </span>
        <span>
          <strong className="font-semibold text-destructive">
            {counts.blockedObservations.toLocaleString()}
          </strong>{" "}
          <span className="text-muted-foreground">blocked</span>
        </span>
        {counts.allowed !== undefined ? (
          <span>
            <strong className="font-semibold">{counts.allowed.toLocaleString()}</strong>{" "}
            <span className="text-muted-foreground">allowed</span>
          </span>
        ) : null}
        {counts.unknownDecisions ? (
          <span>
            {counts.unknownDecisions.toLocaleString()}{" "}
            <span className="text-muted-foreground">unknown</span>
          </span>
        ) : null}
      </div>
    );
  return null;
}

function ActivityLogFilters({
  deviceOptions,
  device,
  setDevice,
  id,
  fromValue,
  live,
  setFromValue,
  toValue,
  setToValue,
  rangeProblem,
  pageSize,
  setPageSize,
}: {
  deviceOptions: DeviceOption[] | null;
  device: string;
  setDevice: import("react").Dispatch<import("react").SetStateAction<string>>;
  id: string;
  fromValue: string;
  live: boolean;
  setFromValue: import("react").Dispatch<import("react").SetStateAction<string>>;
  toValue: string;
  setToValue: import("react").Dispatch<import("react").SetStateAction<string>>;
  rangeProblem: boolean | "" | undefined;
  pageSize: string;
  setPageSize: import("react").Dispatch<import("react").SetStateAction<string>>;
}) {
  return (
    <details className="group relative">
      <summary className="flex h-9 cursor-pointer list-none items-center gap-2 rounded-md border border-input px-3 text-sm hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring">
        <SlidersHorizontal className="size-4" />
        Filters
      </summary>
      <div className="absolute top-11 right-0 z-20 grid w-80 gap-4 rounded-xl border border-border bg-popover p-4 shadow-lg">
        <label className="grid gap-1.5 text-xs text-muted-foreground">
          Device
          {deviceOptions ? (
            <Select value={device} onValueChange={(v) => setDevice(v as string)}>
              <SelectTrigger aria-label="Device">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">All devices</SelectItem>
                {deviceOptions.map((row) => (
                  <SelectItem key={row.key} value={row.id}>
                    {row.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <Input
              aria-label="Device ID"
              value={device === "all" ? "" : device}
              placeholder="Optional device ID"
              onChange={(e) => setDevice(e.target.value || "all")}
            />
          )}
        </label>
        <label htmlFor={`${id}-from`} className="grid gap-1.5 text-xs text-muted-foreground">
          From
          <Input
            id={`${id}-from`}
            type="datetime-local"
            value={fromValue}
            disabled={live}
            onChange={(e) => setFromValue(e.target.value)}
          />
        </label>
        <label htmlFor={`${id}-to`} className="grid gap-1.5 text-xs text-muted-foreground">
          To
          <Input
            id={`${id}-to`}
            type="datetime-local"
            value={toValue}
            disabled={live}
            onChange={(e) => setToValue(e.target.value)}
          />
        </label>
        {live ? (
          <p className="text-xs text-muted-foreground">Pause live to browse a date range.</p>
        ) : null}
        {rangeProblem ? (
          <p role="alert" className="text-xs text-destructive">
            From must be before To.
          </p>
        ) : null}
        <label className="grid gap-1.5 text-xs text-muted-foreground">
          Rows per page
          <Select value={pageSize} onValueChange={(v) => setPageSize(v as string)}>
            <SelectTrigger aria-label="Rows per page">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {["25", "50", "100"].map((size) => (
                <SelectItem key={size} value={size}>
                  {size}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </label>
      </div>
    </details>
  );
}

function ActivityLogSummary({
  events,
  live,
  firstData,
  list,
  lastActivity,
}: {
  events: NetworkEvent[];
  live: boolean;
  firstData: import("@/features/network/runtime/types").EventsPage | undefined;
  list: import("@tanstack/react-query").UseInfiniteQueryResult<
    import("@tanstack/query-core").InfiniteData<
      import("@/features/network/runtime/types").Availability<
        import("@/features/network/runtime/types").EventsPage
      >,
      unknown
    >,
    Error
  >;
  lastActivity: string | undefined;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
      <span>
        {events.length.toLocaleString()}{" "}
        {live
          ? "latest queries"
          : firstData?.total != null
            ? `of ${firstData.total.toLocaleString()} queries`
            : "queries"}
      </span>
      <span role="status">
        {live
          ? list.isError
            ? "Live update failed / retrying"
            : "Live / refreshes every 3 seconds"
          : "Live paused"}
        {lastActivity ? (
          <>
            {" "}
            / Last received <TimeAgo iso={lastActivity} />
          </>
        ) : null}
      </span>
    </div>
  );
}

function ActivityLogResults({
  permissionDenied,
  list,
  refresh,
  first,
  events,
  filtered,
  clear,
  scoped,
}: {
  permissionDenied: boolean;
  list: import("@tanstack/react-query").UseInfiniteQueryResult<
    import("@tanstack/query-core").InfiniteData<
      import("@/features/network/runtime/types").Availability<
        import("@/features/network/runtime/types").EventsPage
      >,
      unknown
    >,
    Error
  >;
  refresh: () => void;
  first:
    | import("@/features/network/runtime/types").Availability<
        import("@/features/network/runtime/types").EventsPage
      >
    | undefined;
  events: NetworkEvent[];
  filtered: boolean;
  clear: () => void;
  scoped: boolean;
}) {
  if (permissionDenied)
    return (
      <EmptyState
        title="Query log access required"
        description="Ask an administrator for Network events access."
      />
    );
  if (list.isPending) return <PageLoading />;
  if (list.isError && !list.data)
    return (
      <EmptyState
        title="Couldn’t load queries"
        action={
          <Button variant="outline" onClick={refresh}>
            Try again
          </Button>
        }
      />
    );
  if (first?.state === "unavailable")
    return <EmptyState title="Query history unavailable" description={first.reason} />;
  if (events.length === 0)
    return (
      <EmptyState
        title={filtered ? "No matching queries" : "No queries received yet"}
        description={
          filtered
            ? "Try a different domain or clear the filters."
            : "New DNS requests will appear here when reporting is connected."
        }
        icon={<Activity className="size-5" />}
        iconVariant="icon"
        action={
          filtered ? (
            <Button variant="outline" onClick={clear}>
              Clear filters
            </Button>
          ) : !scoped ? (
            <Button variant="outline" nativeButton={false} render={<Link to="/dns" />}>
              Check DNS status
            </Button>
          ) : undefined
        }
      />
    );
  return (
    <div className="overflow-x-auto rounded-xl border border-border" aria-busy={list.isFetching}>
      <table className="w-full min-w-[520px] border-collapse text-left">
        <caption className="sr-only">
          Network activity, newest first. Expand a domain for technical details.
        </caption>
        <thead className="border-b border-border bg-muted/35 text-xs font-medium text-muted-foreground">
          <tr>
            {["Time", "Domain", "Client", "Status"].map((label) => (
              <th key={label} scope="col" className="px-3 py-3 font-medium">
                {label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {events.map((event) => (
            <ActivityRow key={event.id} event={event} />
          ))}
        </tbody>
      </table>
    </div>
  );
}

function LoadOlderQueries({
  live,
  list,
}: {
  live: boolean;
  list: import("@tanstack/react-query").UseInfiniteQueryResult<
    import("@tanstack/query-core").InfiniteData<
      import("@/features/network/runtime/types").Availability<
        import("@/features/network/runtime/types").EventsPage
      >,
      unknown
    >,
    Error
  >;
}) {
  if (!live && list.hasNextPage)
    return (
      <div className="flex justify-center">
        <Button
          variant="outline"
          disabled={list.isFetchingNextPage}
          onClick={() => void list.fetchNextPage()}
        >
          {list.isFetchingNextPage ? <Spinner /> : null}Load older queries
        </Button>
      </div>
    );
  return null;
}
