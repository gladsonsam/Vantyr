import { Fragment, useId, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronDown, Globe, Pause, Play, RefreshCw, ShieldCheck } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { networkQueries } from "@/api/queries/network";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { HelpTip } from "@/components/common/HelpTip";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { StatStrip, StatStripDivider, StatStripItem } from "@/components/common/StatStrip";
import { UnavailableSection } from "@/features/network/components/AvailabilityGate";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { ProxyObservation } from "@/features/network/runtime/types";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { cn } from "@/lib/utils";
import {
  HISTORY_RANGES,
  proxyReasonText,
  rangeStart,
  retentionText,
  VISIBILITY_TEXT,
  type HistoryRangeId,
} from "./proxyHistoryLib";
import { useProxyCounts, useProxyHistory } from "./useProxyHistory";

const ALL = "all";

/** The immutable id the worker reported, shortened. Used wherever a name is not (or cannot be) known. */
const shortId = (id: string) => `${id.slice(0, 8)}…`;

function Row({
  event,
  deviceLabel,
  personLabel,
}: {
  event: ProxyObservation;
  deviceLabel: string;
  personLabel: string | null;
}) {
  const [open, setOpen] = useState(false);
  const detailId = useId();
  let site = "Unknown address";
  try {
    site = new URL(event.origin).hostname;
  } catch {
    /* Unreadable observations remain unknown. */
  }
  const when = new Date(event.observedAt);
  const time = Number.isFinite(when.getTime())
    ? when.toLocaleTimeString([], { hour12: false })
    : "Not recorded";
  return (
    <Fragment>
      <tr
        className={cn(
          "border-b border-border/60 hover:bg-muted/35",
          !event.allowed && "bg-destructive/5",
        )}
      >
        <td
          className="px-3 py-2.5 align-top text-xs whitespace-nowrap text-muted-foreground tabular-nums"
          title={event.observedAt}
        >
          {time}
        </td>
        <td className="min-w-40 max-w-72 px-3 py-2.5 align-top">
          <button
            type="button"
            aria-expanded={open}
            aria-controls={detailId}
            onClick={() => setOpen(!open)}
            className="flex w-full items-center gap-2 rounded-sm text-left text-sm font-medium focus-visible:outline-2 focus-visible:outline-ring"
          >
            <span className="min-w-0 truncate" title={site}>
              {site}
            </span>
            <ChevronDown
              aria-hidden="true"
              className={cn(
                "size-3.5 shrink-0 text-muted-foreground transition-transform",
                open && "rotate-180",
              )}
            />
          </button>
          <span className="text-xs text-muted-foreground">{VISIBILITY_TEXT[event.visibility]}</span>
        </td>
        <td className="max-w-48 px-3 py-2.5 align-top text-sm">
          <span className="block truncate" title={deviceLabel}>
            {deviceLabel}
          </span>
        </td>
        <td
          className={cn(
            "px-3 py-2.5 align-top text-sm",
            event.allowed ? "text-success" : "text-destructive",
          )}
        >
          {event.allowed ? "Allowed" : "Blocked"}
        </td>
        <td className="px-3 py-2.5 align-top text-sm text-muted-foreground">
          {proxyReasonText(event.reasonCode, event.filterSource?.sourceId)}
        </td>
      </tr>
      <tr id={detailId} hidden={!open} className="border-b border-border/60 bg-muted/20">
        <td colSpan={5} className="px-4 py-4">
          <dl className="grid gap-3 text-sm sm:grid-cols-2">
            <div>
              <dt className="text-xs text-muted-foreground">Observed address</dt>
              <dd className="break-all tabular-nums text-xs">
                {event.origin}
                {event.path}
              </dd>
            </div>
            <div>
              <dt className="text-xs text-muted-foreground">Request</dt>
              <dd>
                {event.method} /{" "}
                {event.responseStatus === null
                  ? "No response head recorded"
                  : `Response ${event.responseStatus}`}
              </dd>
            </div>
            {event.filterSource ? (
              <div>
                <dt className="text-xs text-muted-foreground">List or service source</dt>
                <dd className="break-words">{event.filterSource.sourceId}</dd>
              </div>
            ) : null}
            {personLabel ? (
              <div>
                <dt className="text-xs text-muted-foreground">Worker-reported person</dt>
                <dd>{personLabel}</dd>
              </div>
            ) : null}
          </dl>
        </td>
      </tr>
    </Fragment>
  );
}

/**
 * Requests the proxy workers reported. These are retained observations, not everything a device did: a
 * page is many requests, a connection that is not inspected shows nothing inside it, and a worker that has
 * not uploaded yet shows nothing at all. A person here is only the worker's claim.
 */
export function ProxyHistoryPage({
  householdId,
  scoped = false,
  eventsLink = null,
}: {
  householdId: string;
  /** The read-only events-only page's URL, for an administrator to copy. */
  eventsLink?: string | null;
  /**
   * Read-only, events-only mode: no inventory reads at all, so a device or person is only the immutable id
   * the worker reported. Nothing is inferred about who owns a device or who a reported person is.
   */
  scoped?: boolean;
}) {
  const devices = useQuery({ ...networkQueries.devices(householdId), enabled: !scoped });
  const persons = useQuery({ ...networkQueries.persons(householdId), enabled: !scoped });
  const [range, setRange] = useState<{ id: HistoryRangeId; from: string | undefined }>(() => ({
    id: "7d",
    from: rangeStart("7d"),
  }));
  const [device, setDevice] = useState<string>(ALL);

  const filters = useMemo(
    () => ({ deviceId: device === ALL ? undefined : device, from: range.from }),
    [device, range.from],
  );
  const [live, setLive] = useState(false);
  const counts = useProxyCounts(filters, live);
  const history = useProxyHistory({ ...filters, limit: 50 }, live);

  const deviceLabels = new Map(
    (scoped ? [] : (devices.data?.devices ?? [])).map((d) => [d.id, d.label]),
  );
  const personLabels = new Map(
    (scoped ? [] : (persons.data?.persons ?? [])).map((p) => [p.id, p.display_name] as const),
  );

  const pages = history.data?.pages ?? [];
  const first = pages[0];
  const unavailable = first?.state === "unavailable" ? first : null;

  const body = (() => {
    if (history.isPending) {
      return (
        <div className="flex items-center justify-center gap-2 py-12 text-sm text-muted-foreground">
          <Spinner /> Loading…
        </div>
      );
    }
    if (history.isError) {
      return (
        <LoadFailedCard
          message="Couldn’t load web requests."
          onRetry={() => void history.refetch()}
        />
      );
    }
    if (unavailable) {
      return <UnavailableSection title="Web requests" reason={unavailable.reason} />;
    }
    const events = pages.flatMap((p) => (p.state === "ready" ? p.data.events : []));
    const meta = first?.state === "ready" ? first.data : null;
    return (
      <ProxyRequestsSection
        events={events}
        deviceLabels={deviceLabels}
        personLabels={personLabels}
        meta={meta}
        history={history}
      />
    );
  })();

  const c = counts.data?.state === "ready" ? counts.data.data : null;
  return (
    <div className="space-y-6">
      <SettingsPageHeader title="Web requests" />
      <div className="flex flex-wrap items-center justify-between gap-3">
        {c ? (
          <StatStrip>
            <StatStripItem icon={ShieldCheck} value={c.observedRequests} label="requests seen" />
            <StatStripDivider />
            <StatStripItem value={c.allowed} label="allowed" tone="text-success" />
            <StatStripDivider />
            <StatStripItem value={c.denied} label="blocked" tone="text-destructive" />
            <StatStripDivider />
            <StatStripItem value={c.inspectedHttps} label="inspected HTTPS" />
            <StatStripDivider />
            <StatStripItem value={c.plainHttp} label="plain HTTP" />
            {c.lastSeen ? (
              <>
                <StatStripDivider />
                <span className="px-2 text-sm text-muted-foreground">
                  last seen <TimeAgo iso={c.lastSeen} />
                </span>
              </>
            ) : null}
            <HelpTip label="About these counts">
              Counts of the requests still stored, for this selection. They are not active
              connections, data used, or everything the device did.
            </HelpTip>
          </StatStrip>
        ) : (
          <span />
        )}
        <ProxyHistoryFilters
          scoped={scoped}
          device={device}
          setDevice={setDevice}
          devices={devices}
          range={range}
          setRange={setRange}
          history={history}
          counts={counts}
          live={live}
          setLive={setLive}
          eventsLink={eventsLink}
        />
      </div>
      {body}
    </div>
  );
}

function ProxyRequestsSection({
  events,
  deviceLabels,
  personLabels,
  meta,
  history,
}: {
  events: ProxyObservation[];
  deviceLabels: Map<string, string>;
  personLabels: Map<string, string>;
  meta: import("@/features/network/runtime/types").ProxyHistoryPage | null;
  history:
    | import("@tanstack/query-core").InfiniteQueryObserverSuccessResult<
        import("@tanstack/query-core").InfiniteData<
          import("@/features/network/runtime/types").Availability<
            import("@/features/network/runtime/types").ProxyHistoryPage
          >,
          unknown
        >,
        Error
      >
    | import("@tanstack/query-core").InfiniteQueryObserverPlaceholderResult<
        import("@tanstack/query-core").InfiniteData<
          import("@/features/network/runtime/types").Availability<
            import("@/features/network/runtime/types").ProxyHistoryPage
          >,
          unknown
        >,
        Error
      >;
}) {
  return (
    <SettingsSection
      title="Requests"
      icon={<Globe />}
      help="Stored requests and connection blocks. Expand a row for details. Connection-only rows have no page path. Requests outside Vantyr and unsaved requests are not included."
    >
      {events.length === 0 ? (
        <p className="px-5 py-6 text-sm text-muted-foreground">
          No web requests received for this selection.
        </p>
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full text-left" aria-label="Web requests">
            <thead className="border-b border-border text-xs text-muted-foreground">
              <tr>
                {["Time", "Website", "Client", "Result", "Why"].map((heading) => (
                  <th key={heading} scope="col" className="px-3 py-2 font-medium">
                    {heading}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {events.map((event) => (
                <Row
                  key={event.id}
                  event={event}
                  deviceLabel={
                    deviceLabels.get(event.deviceId) ?? `Device ${shortId(event.deviceId)}`
                  }
                  personLabel={
                    event.reportedPersonId
                      ? (personLabels.get(event.reportedPersonId) ??
                        `reported person ${shortId(event.reportedPersonId)}`)
                      : null
                  }
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border/60 px-5 py-3">
        <p className="text-xs text-muted-foreground">
          {meta
            ? `Up to ${retentionText(meta.retentionSecs)} / ${meta.retainedEventCap.toLocaleString("en")} stored requests`
            : null}
        </p>
        {history.hasNextPage ? (
          <Button
            variant="outline"
            size="sm"
            disabled={history.isFetchingNextPage}
            onClick={() => void history.fetchNextPage()}
          >
            {history.isFetchingNextPage ? <Spinner /> : null}
            Load more
          </Button>
        ) : events.length > 0 ? (
          <span className="text-xs text-muted-foreground">No more retained requests match.</span>
        ) : null}
      </div>
    </SettingsSection>
  );
}

function ProxyHistoryFilters({
  scoped,
  device,
  setDevice,
  devices,
  range,
  setRange,
  history,
  counts,
  live,
  setLive,
  eventsLink,
}: {
  scoped: boolean;
  device: string;
  setDevice: import("react").Dispatch<import("react").SetStateAction<string>>;
  devices: import("@tanstack/react-query").UseQueryResult<
    { devices: import("../../../api/types").NetworkDevice[] },
    Error
  >;
  range: { id: HistoryRangeId; from: string | undefined };
  setRange: import("react").Dispatch<
    import("react").SetStateAction<{ id: HistoryRangeId; from: string | undefined }>
  >;
  history: import("@tanstack/react-query").UseInfiniteQueryResult<
    import("@tanstack/query-core").InfiniteData<
      import("@/features/network/runtime/types").Availability<
        import("@/features/network/runtime/types").ProxyHistoryPage
      >,
      unknown
    >,
    Error
  >;
  counts: import("@tanstack/react-query").UseQueryResult<
    import("@/features/network/runtime/types").Availability<
      import("@/features/network/runtime/types").ProxyCounts
    >,
    Error
  >;
  live: boolean;
  setLive: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  eventsLink: string | null;
}) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      {scoped ? null : (
        <Select value={device} onValueChange={(v) => setDevice((v as string | null) ?? ALL)}>
          <SelectTrigger aria-label="Device" className="w-44">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>All devices</SelectItem>
            {(devices.data?.devices ?? []).map((d) => (
              <SelectItem key={d.id} value={d.id}>
                {d.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      <Select
        value={range.id}
        onValueChange={(v) => {
          const id = ((v as string | null) ?? "7d") as HistoryRangeId;
          setRange({ id, from: rangeStart(id) });
        }}
      >
        <SelectTrigger aria-label="Time range" className="w-44">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {HISTORY_RANGES.map((r) => (
            <SelectItem key={r.id} value={r.id}>
              {r.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <Button
        variant="outline"
        size="sm"
        disabled={history.isFetching || counts.isFetching}
        onClick={() => {
          void history.refetch();
          void counts.refetch();
        }}
      >
        <RefreshCw className="size-4" aria-hidden="true" />
        Refresh
      </Button>
      <Button
        variant={live ? "default" : "outline"}
        size="sm"
        aria-pressed={live}
        onClick={() => setLive(!live)}
      >
        {live ? (
          <Pause className="size-4" aria-hidden="true" />
        ) : (
          <Play className="size-4" aria-hidden="true" />
        )}
        {live ? "Pause live" : "Live"}
      </Button>
      {eventsLink ? <CopyTextButton text={eventsLink} label="Copy events link" /> : null}
    </div>
  );
}
