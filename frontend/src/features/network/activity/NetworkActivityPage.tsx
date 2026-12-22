import { lazy, Suspense, useContext, useId, useMemo, useState, type ReactNode } from "react";
import { Link, Navigate, useHref, useLocation, useParams, useSearchParams } from "react-router-dom";
import { Activity, Pause, Play, RefreshCw, Search, SlidersHorizontal } from "lucide-react";
import { Tabs, TabsList, TabsTrigger } from "@vantyr/ui/components/tabs";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Popover, PopoverContent, PopoverTrigger } from "@vantyr/ui/components/popover";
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
import type {
  Availability,
  DnsStats,
  Effect,
  NetworkEvent,
} from "@/features/network/runtime/types";
import { useOptionalDnsManagement } from "@/features/network/dns/useDnsConfig";
import { ActivityTable } from "./ActivityTable";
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

/** The first page of DNS: what the devices on the network looked up, newest first. */
export function DnsQueryLogPage() {
  return <NetworkDnsActivity />;
}

/** The websites people opened through the web proxy. DNS has its own query log. */
export function WebRequestsPage() {
  const home = useNetworkHousehold();
  const admin = useNetworkAdmin(home.id);
  return (
    <Suspense fallback={<PageLoading />}>
      <WebRequests householdId={home.id} scoped={!admin} />
    </Suspense>
  );
}

/** `/network/activity` held both logs; its links and filters still open the right one. */
export function LegacyActivityRoute() {
  const { search } = useLocation();
  const web = new URLSearchParams(search).get("view") === "web";
  return <Navigate replace to={web ? "/network/web-requests" : `/network/dns${search}`} />;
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

/** Links use either the policy effect or the word the page shows. */
function decisionParam(value: string | null): "all" | Effect {
  if (value === "deny" || value === "blocked") return "deny";
  if (value === "allow" || value === "allowed") return "allow";
  return "all";
}

function readyData<T>(value: Availability<T> | undefined): T | undefined {
  return value?.state === "ready" ? value.data : undefined;
}

function isAccessError(error: unknown): boolean {
  return isApiError(error) && [401, 403, 404].includes(error.status);
}

function RefreshControls({
  refreshing,
  onRefresh,
  live,
  setLive,
}: {
  refreshing: boolean;
  onRefresh: () => void;
  live: boolean;
  setLive: (live: boolean) => void;
}) {
  return (
    <>
      <Button
        variant="outline"
        size="icon"
        onClick={onRefresh}
        disabled={refreshing}
        aria-label="Refresh"
        title="Refresh"
      >
        <RefreshCw className={refreshing ? "animate-spin motion-reduce:animate-none" : undefined} />
      </Button>
      <Button
        variant={live ? "default" : "outline"}
        aria-pressed={live}
        title="Show new queries as they arrive"
        onClick={() => setLive(!live)}
      >
        {live ? <Pause /> : <Play />}
        {live ? "Pause" : "Live"}
      </Button>
    </>
  );
}

function StaleQueriesNotice({ onRetry }: { onRetry: () => void }) {
  return (
    <p role="alert" className="text-sm text-destructive">
      Couldn’t refresh. Showing the last received queries.{" "}
      <button type="button" onClick={onRetry} className="underline underline-offset-4">
        Retry
      </button>
    </p>
  );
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
  const [decision, setDecision] = useState(() => decisionParam(params.get("decision")));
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
      ...(rangeProblem || live ? null : { from, to }),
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
  const pages = list.data?.pages ?? [];
  const first = pages[0];
  const events = loadedDnsEvents(pages, decision);
  const counts = readyData(stats.data);
  const firstData = readyData(first);
  const lastActivity = firstData?.lastIngestAt ?? counts?.lastIngestAt;
  const permissionDenied = scoped && !list.data && isAccessError(list.error);
  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-52 flex-1">
          <Search
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            aria-label="Search websites"
            placeholder="Search websites…"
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
        <DeviceFilter options={deviceOptions} device={device} setDevice={setDevice} />
        <MoreFilters
          id={id}
          fromValue={fromValue}
          live={live}
          setFromValue={setFromValue}
          toValue={toValue}
          setToValue={setToValue}
          rangeProblem={rangeProblem}
          pageSize={pageSize}
          setPageSize={setPageSize}
          scopedLink={scopedLink}
        />
        <RefreshControls
          refreshing={list.isFetching}
          onRefresh={refresh}
          live={live}
          setLive={setLive}
        />
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <Tabs value={decision} onValueChange={(value) => setDecision(value as "all" | Effect)}>
            <TabsList aria-label="Result">
              <TabsTrigger value="all">All</TabsTrigger>
              <TabsTrigger value="deny">Blocked</TabsTrigger>
              <TabsTrigger value="allow">Allowed</TabsTrigger>
            </TabsList>
          </Tabs>
          {filtered ? (
            <Button variant="ghost" size="sm" onClick={clear}>
              Clear
            </Button>
          ) : null}
        </div>
        <LogSummary counts={counts} lastActivity={lastActivity} failed={live && list.isError} />
      </div>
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
      {list.isError && list.data ? <StaleQueriesNotice onRetry={refresh} /> : null}
      {<LoadOlderQueries live={live} list={list} />}
      {firstData ? <RetentionLine page={firstData} /> : null}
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

/** One line on the last day, so the table starts near the top of the page. */
function LogSummary({
  counts,
  lastActivity,
  failed,
}: {
  counts: DnsStats | undefined;
  lastActivity: string | undefined;
  failed: boolean;
}) {
  return (
    <p className="text-sm text-muted-foreground tabular-nums" role="status">
      {failed ? <span className="text-warning">Live update failed. Retrying. </span> : null}
      {counts ? (
        <>
          <span className="text-foreground">{counts.observations.toLocaleString()}</span> lookups in
          24 hours,{" "}
          <span className="text-destructive">{counts.blockedObservations.toLocaleString()}</span>{" "}
          blocked
        </>
      ) : null}
      {lastActivity ? (
        <span className="max-sm:hidden">
          {counts ? ". " : ""}Last one <TimeAgo iso={lastActivity} />
        </span>
      ) : null}
    </p>
  );
}

function DeviceFilter({
  options,
  device,
  setDevice,
}: {
  options: DeviceOption[] | null;
  device: string;
  setDevice: (value: string) => void;
}) {
  if (!options)
    return (
      <Input
        aria-label="Device ID"
        className="w-44"
        value={device === "all" ? "" : device}
        placeholder="Device ID"
        onChange={(e) => setDevice(e.target.value || "all")}
      />
    );
  return (
    <Select
      value={device}
      onValueChange={(v) => setDevice(v as string)}
      items={[
        { value: "all", label: "All devices" },
        ...options.map((row) => ({ value: row.id, label: row.label })),
      ]}
    >
      <SelectTrigger className="w-44" aria-label="Device">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="all">All devices</SelectItem>
        {options.map((row) => (
          <SelectItem key={row.key} value={row.id}>
            {row.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

/** Time range and page size: needed now and then, so they stay out of the way. */
function MoreFilters({
  id,
  fromValue,
  live,
  setFromValue,
  toValue,
  setToValue,
  rangeProblem,
  pageSize,
  setPageSize,
  scopedLink,
}: {
  id: string;
  fromValue: string;
  live: boolean;
  setFromValue: (value: string) => void;
  toValue: string;
  setToValue: (value: string) => void;
  rangeProblem: boolean | "" | undefined;
  pageSize: string;
  setPageSize: (value: string) => void;
  scopedLink: string | null;
}) {
  return (
    <Popover>
      <PopoverTrigger
        render={<Button variant="outline" size="icon" aria-label="Time range and more" />}
      >
        <SlidersHorizontal />
      </PopoverTrigger>
      <PopoverContent align="end" className="grid w-80 gap-4 p-4">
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
          <p className="text-xs text-muted-foreground">Pause live to pick a time range.</p>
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
        {scopedLink ? (
          <Link to={scopedLink} className="text-xs underline-offset-4 hover:underline">
            Page to share with people who only see the log
          </Link>
        ) : null}
      </PopoverContent>
    </Popover>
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
      Availability<import("@/features/network/runtime/types").EventsPage>,
      unknown
    >,
    Error
  >;
  refresh: () => void;
  first: Availability<import("@/features/network/runtime/types").EventsPage> | undefined;
  events: NetworkEvent[];
  filtered: boolean;
  clear: () => void;
  scoped: boolean;
}) {
  const canAct = useOptionalDnsManagement() !== null;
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
            <Button
              variant="outline"
              nativeButton={false}
              render={<Link to="/network/dns/status" />}
            >
              Check DNS status
            </Button>
          ) : undefined
        }
      />
    );
  return <ActivityTable events={events} busy={list.isFetching} canAct={canAct} />;
}

function LoadOlderQueries({
  live,
  list,
}: {
  live: boolean;
  list: import("@tanstack/react-query").UseInfiniteQueryResult<
    import("@tanstack/query-core").InfiniteData<
      Availability<import("@/features/network/runtime/types").EventsPage>,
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
