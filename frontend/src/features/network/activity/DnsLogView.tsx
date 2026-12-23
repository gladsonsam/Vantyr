import { useId, useMemo, useState, type ReactNode } from "react";
import { Link, useSearchParams } from "react-router-dom";
import type { InfiniteData, UseInfiniteQueryResult } from "@tanstack/react-query";
import { Pause, Play, Search, SlidersHorizontal } from "lucide-react";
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
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { PageLoading } from "@/features/network/components/PageLoading";
import { useOptionalDnsManagement } from "@/features/network/dns/useDnsConfig";
import { useDebouncedCommit } from "@/features/network/lib/useDebouncedCommit";
import { statsSpanText } from "@/features/network/runtime/statsSpan";
import { useDnsStatsQuery } from "@/features/network/runtime/useRuntimeQueries";
import type {
  Availability,
  DnsStats,
  Effect,
  EventsPage,
  NetworkEvent,
} from "@/features/network/runtime/types";
import { useMediaQuery } from "@/hooks/useMediaQuery";
import { ActivityTable } from "./ActivityTable";
import { eventDecision } from "./evidenceLib";
import { useActivityEvents } from "./useActivityEvents";

const PAGE = 100;
const NO_DEVICES: DeviceOption[] = [];
const RESULTS: { value: "all" | Effect; label: string }[] = [
  { value: "all", label: "All" },
  { value: "deny", label: "Blocked" },
  { value: "allow", label: "Allowed" },
];

export interface DeviceOption {
  id: string;
  label: string;
  /** What the device is called everywhere else, when that differs from its name in the filter. */
  name?: string;
}

interface Filters {
  decision: "all" | Effect;
  /** A device id, or "all". */
  device: string;
  from: string;
  to: string;
}

const NO_FILTERS: Filters = { decision: "all", device: "all", from: "", to: "" };

function instant(value: string, end = false) {
  if (!value) return undefined;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return undefined;
  if (end) date.setSeconds(59, 999);
  return date.toISOString();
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

/**
 * The query log itself: search, filters, rows and one Pause. It needs a network runtime above it, and
 * offers Block where the DNS settings are available. `DnsLog` brings both along.
 */
export function DnsLogView({
  deviceId,
  devices = NO_DEVICES,
  shareLink,
  scoped = false,
}: {
  /** Fixes the log to one device: no device names and no device filter. */
  deviceId?: string;
  /** What can be picked in the device filter. Left out, it offers the devices seen in the log. */
  devices?: DeviceOption[];
  shareLink?: string | null;
  /** Someone who may only read the log: nothing here leads to pages they can't open. */
  scoped?: boolean;
}) {
  const [params] = useSearchParams();
  // An address like ?q=example.com belongs to the log's own page, not to a device that shows it.
  const initial = deviceId ? null : params;
  const [live, setLive] = useState(true);
  const [search, setSearch] = useState(() => initial?.get("q") ?? "");
  const [filters, setFilters] = useState<Filters>(() => ({
    ...NO_FILTERS,
    decision: decisionParam(initial?.get("decision") ?? null),
    device: initial?.get("device") || "all",
  }));
  const change = (patch: Partial<Filters>) => setFilters((current) => ({ ...current, ...patch }));

  const { query, ranged, rangeProblem } = useLogQuery(deviceId, search, filters);
  // Nothing new arrives in a time range that was picked by hand.
  const following = live && !ranged;
  const list = useActivityEvents(query, following);
  const stats = useDnsStatsQuery({ range: "24h", ...(deviceId ? { deviceId } : {}) }, following);
  const pages = list.data?.pages ?? [];
  const events = loadedDnsEvents(pages, filters.decision, devices);
  const firstData = readyData(pages[0]);
  const filtered = Boolean(search) || activeFilters(filters) > 0;

  return (
    <div className="space-y-5">
      {list.isError && list.data ? (
        <ActionNotice
          tone="warning"
          title="Couldn’t refresh. Showing the last lookups we have."
          action={<RetryButton onClick={() => void list.refetch()} />}
        />
      ) : null}
      <SectionCard rows label="DNS log">
        <div className="flex items-center gap-2 px-5 py-3 max-sm:px-4">
          <SearchBox initial={search} onSearch={setSearch} />
          <LogFilters
            filters={filters}
            onChange={change}
            devices={deviceId ? null : devices.length ? devices : seenDevices(events)}
            rangeProblem={rangeProblem}
            keepDays={firstData?.retention.keepDays}
            shareLink={shareLink}
          />
          {ranged ? null : (
            <PauseButton
              live={live}
              onToggle={() => {
                if (!live) void list.refetch();
                setLive(!live);
              }}
            />
          )}
        </div>
        <LogRows
          list={list}
          events={events}
          filtered={filtered}
          scoped={scoped}
          oneDevice={deviceId !== undefined}
        />
        <LogFooter counts={readyData(stats.data)} list={list} />
      </SectionCard>
      {firstData?.paginationLimited ? (
        <p className="text-sm text-muted-foreground">
          Some older lookups can’t be shown. Pick a shorter time range to see more.
        </p>
      ) : null}
    </div>
  );
}

/** What to ask the server for. A time range that ends before it starts is left out. */
function useLogQuery(deviceId: string | undefined, search: string, filters: Filters) {
  const from = instant(filters.from);
  const to = instant(filters.to, true);
  const rangeProblem = Boolean(from && to && from > to);
  const device = deviceId ?? (filters.device === "all" ? undefined : filters.device);
  const { decision } = filters;
  const query = useMemo(
    () => ({
      source: "dns" as const,
      grouping: "raw" as const,
      decision,
      deviceId: device,
      search: search.trim() || undefined,
      ...(rangeProblem ? null : { from, to }),
      limit: PAGE,
    }),
    [decision, device, search, from, to, rangeProblem],
  );
  return { query, rangeProblem, ranged: !rangeProblem && Boolean(from || to) };
}

function SearchBox({ initial, onSearch }: { initial: string; onSearch: (search: string) => void }) {
  const [draft, setDraft] = useState(initial);
  const commit = useDebouncedCommit<string>(onSearch);
  return (
    <InputGroup className="min-w-0 flex-1">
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
          commit(event.target.value);
        }}
      />
    </InputGroup>
  );
}

function PauseButton({ live, onToggle }: { live: boolean; onToggle: () => void }) {
  const label = live ? "Pause" : "Resume";
  return (
    <Button
      variant="outline"
      className="max-sm:size-9 max-sm:px-0"
      aria-label={label}
      title={live ? "Stop adding new lookups" : "Show new lookups as they arrive"}
      onClick={onToggle}
    >
      {live ? <Pause /> : <Play />}
      <span className="max-sm:hidden">{label}</span>
    </Button>
  );
}

function LogFooter({ counts, list }: { counts: DnsStats | undefined; list: EventsList }) {
  if (!counts && !list.hasNextPage) return null;
  return (
    <div className="flex min-h-13 flex-wrap items-center justify-between gap-3 px-5 py-2.5 max-sm:px-4">
      <LogSummary counts={counts} />
      {list.hasNextPage ? <LoadOlderButton list={list} /> : null}
    </div>
  );
}

const activeFilters = (filters: Filters) =>
  (Object.keys(NO_FILTERS) as (keyof Filters)[]).filter(
    (name) => filters[name] !== NO_FILTERS[name],
  ).length;

/** The loaded lookups, once each, with the names the devices have in the rest of the app. */
function loadedDnsEvents(
  pages: Availability<EventsPage>[],
  decision: "all" | Effect,
  devices: DeviceOption[],
) {
  const names = new Map(devices.map((device) => [device.id, device.name ?? device.label]));
  const seen = new Set<string>();
  const events: NetworkEvent[] = [];
  for (const page of pages) {
    if (page.state !== "ready") continue;
    for (const event of page.data.events) {
      if (seen.has(event.id) || (decision !== "all" && eventDecision(event) !== decision)) continue;
      seen.add(event.id);
      const name = event.deviceId ? names.get(event.deviceId) : undefined;
      events.push(name ? { ...event, deviceLabel: name } : event);
    }
  }
  return events;
}

/** The devices in the loaded lookups, for people who can't read the household's list. */
function seenDevices(events: NetworkEvent[]): DeviceOption[] {
  const labels = new Map(
    events.flatMap((event) => (event.deviceId ? [[event.deviceId, event.deviceLabel]] : [])),
  );
  return [...labels].map(([id, label]) => ({ id, label }));
}

/** One line on what was counted. Always rendered, so the button beside it keeps its place. */
function LogSummary({ counts }: { counts: DnsStats | undefined }) {
  if (!counts || counts.observations === 0) return <span />;
  const span = statsSpanText(counts.window);
  return (
    <p className="text-sm text-muted-foreground tabular-nums">
      {counts.observations.toLocaleString()} lookups{" "}
      {span.startsWith("since") ? span : `in the ${span}`},{" "}
      {counts.blockedObservations.toLocaleString()} blocked
    </p>
  );
}

interface FilterProps {
  filters: Filters;
  onChange: (patch: Partial<Filters>) => void;
  /** Null when the log is about one device. */
  devices: DeviceOption[] | null;
}

/** Result and device sit beside the search; on a phone everything is behind one button. */
function LogFilters({
  rangeProblem,
  keepDays,
  shareLink,
  ...rest
}: FilterProps & {
  rangeProblem: boolean;
  keepDays: number | undefined;
  shareLink?: string | null;
}) {
  const phone = useMediaQuery("(max-width: 639px)");
  const { filters, onChange } = rest;
  const active = activeFilters(filters);
  return (
    <>
      {phone ? null : <MainFilters {...rest} />}
      <Popover>
        {phone ? (
          <PopoverTrigger render={<Button variant="outline" />}>
            <SlidersHorizontal />
            Filters{active ? ` (${active})` : ""}
          </PopoverTrigger>
        ) : (
          <PopoverTrigger
            render={
              <Button
                variant="outline"
                size="icon"
                aria-label="Time range"
                title="Time range"
                className={filters.from || filters.to ? "text-primary" : undefined}
              />
            }
          >
            <SlidersHorizontal />
          </PopoverTrigger>
        )}
        <PopoverContent align="end" className="grid w-80 max-w-[calc(100vw-2rem)] gap-4 p-4">
          {phone ? <MainFilters {...rest} wide /> : null}
          <TimeRange filters={filters} onChange={onChange} problem={rangeProblem} />
          {active ? (
            <Button variant="outline" onClick={() => onChange(NO_FILTERS)}>
              Clear filters
            </Button>
          ) : null}
          {shareLink ? (
            <Link to={shareLink} className="text-xs underline-offset-4 hover:underline">
              Open the page to share
            </Link>
          ) : null}
          {keepDays ? (
            <p className="text-xs text-muted-foreground">
              Lookups are kept for up to {keepDays} {keepDays === 1 ? "day" : "days"}.
            </p>
          ) : null}
        </PopoverContent>
      </Popover>
    </>
  );
}

function TimeRange({
  filters,
  onChange,
  problem,
}: Omit<FilterProps, "devices"> & { problem: boolean }) {
  const id = useId();
  return (
    <>
      <Labelled label="From" htmlFor={`${id}-from`}>
        <Input
          id={`${id}-from`}
          type="datetime-local"
          value={filters.from}
          onChange={(e) => onChange({ from: e.target.value })}
        />
      </Labelled>
      <Labelled label="To" htmlFor={`${id}-to`}>
        <Input
          id={`${id}-to`}
          type="datetime-local"
          value={filters.to}
          onChange={(e) => onChange({ to: e.target.value })}
        />
      </Labelled>
      {problem ? (
        <p role="alert" className="text-xs text-destructive">
          From must be before To.
        </p>
      ) : null}
    </>
  );
}

function Labelled({
  label,
  htmlFor,
  children,
}: {
  label: string;
  htmlFor: string;
  children: ReactNode;
}) {
  return (
    <div className="grid gap-1.5">
      <label htmlFor={htmlFor} className="text-xs text-muted-foreground">
        {label}
      </label>
      {children}
    </div>
  );
}

function MainFilters({
  filters,
  onChange,
  devices,
  wide = false,
}: FilterProps & { wide?: boolean }) {
  const known = devices?.some((device) => device.id === filters.device) ?? true;
  const options = [
    { value: "all", label: "All devices" },
    ...(devices ?? []).map((device) => ({ value: device.id, label: device.label })),
    // A device picked by a link, before the list of devices is known.
    ...(known || filters.device === "all" ? [] : [{ value: filters.device, label: "One device" }]),
  ];
  return (
    <>
      <SegmentToggle<"all" | Effect>
        label="Result"
        value={filters.decision}
        onChange={(decision) => onChange({ decision })}
        options={RESULTS}
        className={wide ? "[&>button]:flex-1 [&>button]:py-1.5" : undefined}
      />
      {devices ? (
        <Select
          value={filters.device}
          onValueChange={(device) => onChange({ device: device as string })}
          items={options}
        >
          <SelectTrigger className={wide ? "w-full" : "w-44"} aria-label="Device">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {options.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
    </>
  );
}

type EventsList = UseInfiniteQueryResult<InfiniteData<Availability<EventsPage>>, Error>;

function LogRows({
  list,
  events,
  filtered,
  scoped,
  oneDevice,
}: {
  list: EventsList;
  events: NetworkEvent[];
  filtered: boolean;
  scoped: boolean;
  oneDevice: boolean;
}) {
  const canAct = useOptionalDnsManagement() !== null;
  const first = list.data?.pages[0];
  if (scoped && !list.data && isAccessError(list.error))
    return <SectionEmpty>Ask an administrator to let you see the DNS log.</SectionEmpty>;
  if (list.isPending) return <PageLoading />;
  if (list.isError && !list.data)
    return (
      <div role="alert" className="flex flex-wrap items-center justify-between gap-3 px-5 py-4">
        <p className="text-sm text-destructive">Couldn’t load the DNS log</p>
        <RetryButton onClick={() => void list.refetch()} />
      </div>
    );
  if (first?.state === "unavailable") return <SectionEmpty>{first.reason}</SectionEmpty>;
  if (events.length === 0)
    return filtered ? (
      <SectionEmpty>No matching lookups</SectionEmpty>
    ) : (
      <NoLookups checkGateway={!scoped && !oneDevice} />
    );
  return (
    <ActivityTable
      events={events}
      busy={list.isPlaceholderData}
      canAct={canAct}
      oneDevice={oneDevice}
    />
  );
}

function NoLookups({ checkGateway }: { checkGateway: boolean }) {
  if (!checkGateway) return <SectionEmpty>No lookups yet</SectionEmpty>;
  return (
    <div className="flex flex-col items-center gap-4 px-5 py-12 text-sm">
      <p className="text-muted-foreground">No lookups yet</p>
      <Button variant="outline" nativeButton={false} render={<Link to="/network/dns/status" />}>
        Check gateway status
      </Button>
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
