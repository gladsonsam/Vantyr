import { useMemo, useState, type ReactNode } from "react";
import { useHref } from "react-router-dom";
import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import { Pause, Play } from "lucide-react";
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
import type { NetworkDevice } from "@/api/types/network";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { UnavailableSection } from "@/features/network/components/AvailabilityGate";
import type { ProxyCounts, ProxyObservation } from "@/features/network/runtime/types";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { HISTORY_RANGES, rangeStart, retentionText, type HistoryRangeId } from "./proxyHistoryLib";
import { ProxyRequestsTable, type RequestNames } from "./ProxyRequestsTable";
import { useProxyCounts, useProxyHistory } from "./useProxyHistory";

const ALL = "all";

interface Range {
  id: HistoryRangeId;
  from: string | undefined;
}

/** Without the inventory (or for a removed device) only part of the id is known. */
const unnamed = (kind: string, id: string) => `${kind} ${id.slice(0, 8)}`;

function useRequestNames(householdId: string, scoped: boolean) {
  const devices = useQuery({ ...networkQueries.devices(householdId), enabled: !scoped });
  const persons = useQuery({ ...networkQueries.persons(householdId), enabled: !scoped });
  const names = useMemo<RequestNames>(() => {
    const deviceNames = new Map((devices.data?.devices ?? []).map((d) => [d.id, d.label]));
    const personNames = new Map((persons.data?.persons ?? []).map((p) => [p.id, p.display_name]));
    return {
      device: (id) => deviceNames.get(id) ?? unnamed("Device", id),
      person: (id) => personNames.get(id) ?? unnamed("Person", id),
    };
  }, [devices.data, persons.data]);
  return { names, devices };
}

/**
 * Requests the web proxy reported, for one household. They are only the requests still stored: a page is
 * many requests, and a connection that is not inspected shows no page. A person is the worker's claim.
 */
export function ProxyHistoryPage({
  householdId,
  scoped = false,
}: {
  householdId: string;
  /**
   * Read-only, activity-only mode: no inventory reads at all, so a device or person is only the id the
   * worker reported. Nothing is inferred about who owns a device or who a reported person is.
   */
  scoped?: boolean;
}) {
  const { names, devices } = useRequestNames(householdId, scoped);
  const shareHref = useHref(`/network/proxy-requests/${householdId}`);
  const [range, setRange] = useState<Range>(() => ({ id: "7d", from: rangeStart("7d") }));
  const [device, setDevice] = useState<string>(ALL);
  const [live, setLive] = useState(false);
  const filters = useMemo(
    () => ({ deviceId: device === ALL ? undefined : device, from: range.from }),
    [device, range.from],
  );
  const counts = useProxyCounts(filters, live);
  const history = useProxyHistory({ ...filters, limit: 50 }, live);
  const pages = history.data?.pages ?? [];
  const first = pages[0];
  const events = pages.flatMap((p) => (p.state === "ready" ? p.data.events : []));
  const page = (content: ReactNode) => (
    <div className="space-y-6">
      {scoped ? null : <SettingsPageHeader title="Web requests" />}
      {content}
    </div>
  );

  if (history.isError && !history.data) {
    return page(
      <LoadFailedCard
        message="Couldn’t load the web requests"
        onRetry={() => void history.refetch()}
      />,
    );
  }
  if (first?.state === "unavailable") {
    return page(<UnavailableSection title="Web requests" reason={first.reason} />);
  }
  return page(
    <SectionCard rows label="Web requests">
      <div className="flex flex-wrap items-center gap-2 px-5 py-3">
        {scoped ? null : (
          <DeviceSelect device={device} onChange={setDevice} devices={devices.data?.devices} />
        )}
        <RangeSelect range={range} onChange={setRange} />
        <div className="ml-auto flex items-center gap-2">
          {scoped ? null : (
            <CopyTextButton
              text={new URL(shareHref, window.location.origin).href}
              label="Copy link for a viewer"
            />
          )}
          <RefreshButton
            loading={history.isFetching || counts.isFetching}
            onClick={() => {
              void history.refetch();
              void counts.refetch();
            }}
          />
          <LiveButton live={live} onChange={setLive} />
        </div>
      </div>
      <HistoryBody history={history} events={events} names={names} counts={counts} />
    </SectionCard>,
  );
}

function LiveButton({ live, onChange }: { live: boolean; onChange: (live: boolean) => void }) {
  return (
    <Button
      variant={live ? "default" : "outline"}
      size="sm"
      aria-pressed={live}
      title="Show new requests as they arrive"
      onClick={() => onChange(!live)}
    >
      {live ? <Pause /> : <Play />}
      {live ? "Pause" : "Live"}
    </Button>
  );
}

type Counts = UseQueryResult<{ state: "ready"; data: ProxyCounts } | { state: "unavailable" }>;

function HistoryBody({
  history,
  events,
  names,
  counts,
}: {
  history: ReturnType<typeof useProxyHistory>;
  events: ProxyObservation[];
  names: RequestNames;
  counts: Counts;
}) {
  if (history.isPending)
    return (
      <div className="flex items-center justify-center gap-2 py-12 text-sm text-muted-foreground">
        <Spinner /> Loading…
      </div>
    );
  return (
    <>
      {history.isError ? (
        <p role="alert" className="px-5 py-3 text-sm text-warning">
          Couldn’t refresh. These are the last requests we have.
        </p>
      ) : null}
      {events.length > 0 ? (
        <ProxyRequestsTable events={events} names={names} busy={history.isFetching} />
      ) : (
        <SectionEmpty>No web requests</SectionEmpty>
      )}
      {events.length > 0 ? (
        <div className="flex min-h-13 flex-wrap items-center justify-between gap-3 px-5 py-2.5">
          <RequestSummary counts={counts} />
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
          ) : null}
        </div>
      ) : null}
    </>
  );
}

/** One line for the whole selection, not just the rows loaded so far. */
function RequestSummary({ counts }: { counts: Counts }) {
  if (counts.data?.state !== "ready") return <span />;
  const { observedRequests, denied, retentionSecs } = counts.data.data;
  return (
    <p className="text-sm text-muted-foreground tabular-nums">
      {observedRequests.toLocaleString()} requests, {denied.toLocaleString()} blocked. Kept for{" "}
      {retentionText(retentionSecs)}.
    </p>
  );
}

function DeviceSelect({
  device,
  onChange,
  devices = [],
}: {
  device: string;
  onChange: (device: string) => void;
  devices?: NetworkDevice[];
}) {
  return (
    <Select value={device} onValueChange={(v) => onChange((v as string | null) ?? ALL)}>
      <SelectTrigger aria-label="Device" className="w-44">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={ALL}>All devices</SelectItem>
        {devices.map((d) => (
          <SelectItem key={d.id} value={d.id}>
            {d.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function RangeSelect({ range, onChange }: { range: Range; onChange: (range: Range) => void }) {
  return (
    <Select
      value={range.id}
      onValueChange={(v) => {
        const id = ((v as string | null) ?? "7d") as HistoryRangeId;
        onChange({ id, from: rangeStart(id) });
      }}
    >
      <SelectTrigger aria-label="Time range" className="w-40">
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
  );
}
