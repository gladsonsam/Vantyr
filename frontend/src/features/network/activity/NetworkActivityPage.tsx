import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { lazy, Suspense, useContext, useId, useMemo, useState, type ReactNode } from "react";
import { Link, Navigate, useHref, useLocation, useParams, useSearchParams } from "react-router-dom";
import type { InfiniteData, UseInfiniteQueryResult } from "@tanstack/react-query";
import { Pause, Play, RefreshCw, Search, SlidersHorizontal } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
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
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { useDeviceRows } from "@/features/devices/hooks/useDeviceRows";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { PageLoading } from "@/features/network/components/PageLoading";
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
  EventsPage,
  NetworkEvent,
} from "@/features/network/runtime/types";
import { useOptionalDnsManagement } from "@/features/network/dns/useDnsConfig";
import { ActivityTable } from "./ActivityTable";
import { eventDecision } from "./evidenceLib";
import { useActivityEvents, useResetActivityEvents } from "./useActivityEvents";

const DEVICE_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const RESULTS: { value: "all" | Effect; label: string }[] = [
  { value: "all", label: "All" },
  { value: "deny", label: "Blocked" },
  { value: "allow", label: "Allowed" },
];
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
  usePageHeader({ title: "Query log" });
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
        title="Show new lookups as they arrive"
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
    <ActionNotice
      tone="warning"
      title="Couldn’t refresh. Showing the last lookups we have."
      action={<RetryButton onClick={onRetry} />}
    />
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
  const events = loadedDnsEvents(pages, decision);
  const counts = readyData(stats.data);
  const firstData = readyData(pages[0]);
  const canLoadOlder = !live && list.hasNextPage;
  return (
    <div className="space-y-5">
      {list.isError && list.data ? <StaleQueriesNotice onRetry={refresh} /> : null}
      <SectionCard rows label="Query log">
        <div className="flex flex-wrap items-center gap-2 px-5 py-3">
          <InputGroup className="min-w-52 flex-1">
            <InputGroupAddon>
              <Search />
            </InputGroupAddon>
            <InputGroupInput
              type="search"
              aria-label="Search websites"
              placeholder="Search websites"
              value={draft}
              maxLength={128}
              autoComplete="off"
              onChange={(event) => {
                setDraft(event.target.value);
                commitSearch(event.target.value);
              }}
            />
          </InputGroup>
          {filtered ? (
            <Button variant="ghost" onClick={clear}>
              Clear
            </Button>
          ) : null}
          <SegmentToggle<"all" | Effect>
            label="Result"
            value={decision}
            onChange={setDecision}
            options={RESULTS}
          />
          <DeviceFilter options={deviceOptions} device={device} setDevice={setDevice} />
          <MoreFilters
            id={id}
            fromValue={fromValue}
            live={live}
            setFromValue={setFromValue}
            toValue={toValue}
            setToValue={setToValue}
            rangeProblem={Boolean(rangeProblem)}
            pageSize={pageSize}
            setPageSize={setPageSize}
            scopedLink={scopedLink}
            keepDays={firstData?.retention.keepDays}
          />
          <RefreshControls
            refreshing={list.isFetching}
            onRefresh={refresh}
            live={live}
            setLive={setLive}
          />
        </div>
        <ActivityLogResults
          permissionDenied={scoped && !list.data && isAccessError(list.error)}
          list={list}
          refresh={refresh}
          events={events}
          filtered={filtered}
          scoped={scoped}
        />
        {counts || canLoadOlder ? (
          <div className="flex min-h-13 flex-wrap items-center justify-between gap-3 px-5 py-2.5">
            <LogSummary counts={counts} />
            {canLoadOlder ? <LoadOlderButton list={list} /> : null}
          </div>
        ) : null}
      </SectionCard>
      {firstData?.truncated || firstData?.paginationLimited ? (
        <p className="text-sm text-muted-foreground">
          Some older lookups may be missing. Narrow the time range to see more.
        </p>
      ) : null}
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

/** One line on the last day. Always rendered, so the button beside it keeps its place. */
function LogSummary({ counts }: { counts: DnsStats | undefined }) {
  if (!counts) return <span />;
  return (
    <p className="text-sm text-muted-foreground tabular-nums">
      {counts.observations.toLocaleString()} lookups in the last 24 hours,{" "}
      {counts.blockedObservations.toLocaleString()} blocked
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
  keepDays,
}: {
  id: string;
  fromValue: string;
  live: boolean;
  setFromValue: (value: string) => void;
  toValue: string;
  setToValue: (value: string) => void;
  rangeProblem: boolean;
  pageSize: string;
  setPageSize: (value: string) => void;
  scopedLink: string | null;
  keepDays: number | undefined;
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
            Open the page to share
          </Link>
        ) : null}
        {keepDays ? (
          <p className="text-xs text-muted-foreground">
            Lookups are kept for {keepDays} {keepDays === 1 ? "day" : "days"}.
          </p>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}

type EventsList = UseInfiniteQueryResult<InfiniteData<Availability<EventsPage>>, Error>;

function ActivityLogResults({
  permissionDenied,
  list,
  refresh,
  events,
  filtered,
  scoped,
}: {
  permissionDenied: boolean;
  list: EventsList;
  refresh: () => void;
  events: NetworkEvent[];
  filtered: boolean;
  scoped: boolean;
}) {
  const canAct = useOptionalDnsManagement() !== null;
  const first = list.data?.pages[0];
  if (permissionDenied)
    return <SectionEmpty>Ask an administrator for Network events access.</SectionEmpty>;
  if (list.isPending) return <PageLoading />;
  if (list.isError && !list.data)
    return (
      <div role="alert" className="flex flex-wrap items-center justify-between gap-3 px-5 py-4">
        <p className="text-sm text-destructive">Couldn’t load the query log</p>
        <RetryButton onClick={refresh} />
      </div>
    );
  if (first?.state === "unavailable") return <SectionEmpty>{first.reason}</SectionEmpty>;
  if (events.length === 0) return <NoLookups filtered={filtered} scoped={scoped} />;
  return <ActivityTable events={events} busy={list.isFetching} canAct={canAct} />;
}

function NoLookups({ filtered, scoped }: { filtered: boolean; scoped: boolean }) {
  if (filtered) return <SectionEmpty>No matching lookups</SectionEmpty>;
  return (
    <div className="flex flex-col items-center gap-4 px-5 py-12 text-sm">
      <p className="text-muted-foreground">No lookups yet</p>
      {scoped ? null : (
        <Button variant="outline" nativeButton={false} render={<Link to="/network/dns/status" />}>
          Check gateway status
        </Button>
      )}
    </div>
  );
}

function LoadOlderButton({ list }: { list: EventsList }) {
  return (
    <Button
      variant="outline"
      size="sm"
      disabled={list.isFetchingNextPage}
      onClick={() => void list.fetchNextPage()}
    >
      {list.isFetchingNextPage ? <Spinner /> : null}
      Load older
    </Button>
  );
}
