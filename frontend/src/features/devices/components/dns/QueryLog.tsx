import { useState } from "react";
import { Search } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { ActivityTable } from "@/features/network/activity/ActivityTable";
import { sourceSupported } from "@/features/network/activity/evidenceLib";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useOptionalDnsManagement } from "@/features/network/dns/useDnsConfig";
import { useDebouncedCommit } from "@/features/network/lib/useDebouncedCommit";
import { useEventsQuery } from "@/features/network/runtime/useRuntimeQueries";
import type {
  Effect,
  EventsPage,
  EventSource,
  NetworkEvent,
} from "@/features/network/runtime/types";

const PAGE = 15;
type ResultFilter = "all" | Effect;

const COPY = {
  dns: { title: "Recent lookups", empty: "No lookups", failed: "Couldn’t load lookups" },
  proxy: { title: "Recent requests", empty: "No requests", failed: "Couldn’t load requests" },
} as const;

/** Every DNS (or proxy) decision for this device, newest first, searchable and filterable. */
export function QueryLog({
  deviceId,
  source = "dns",
}: {
  deviceId: string;
  source?: Extract<EventSource, "dns" | "proxy">;
}) {
  const copy = COPY[source];
  const [search, setSearch] = useState("");
  const [appliedSearch, setAppliedSearch] = useState("");
  const [result, setResult] = useState<ResultFilter>("all");
  // Pages are followed by cursor: cursors[i] opens page i + 1, so Previous just drops the last one.
  const [cursors, setCursors] = useState<string[]>([]);
  const commitSearch = useDebouncedCommit<string>((value) => {
    setAppliedSearch(value);
    setCursors([]);
  });
  const query = useEventsQuery({
    deviceId,
    source,
    search: appliedSearch.trim() || undefined,
    decision: result,
    limit: PAGE,
    cursor: cursors[cursors.length - 1],
  });
  if (query.isError)
    return <LoadFailedCard message={copy.failed} onRetry={() => void query.refetch()} />;
  if (query.data?.state === "unavailable") return null;
  const data = query.data?.data;
  if (data && !sourceSupported(data.capabilities, source)) return null;

  return (
    <SectionCard
      rows
      title={copy.title}
      action={
        <>
          <SegmentToggle<ResultFilter>
            label="Show"
            value={result}
            onChange={(next) => {
              setResult(next);
              setCursors([]);
            }}
            options={[
              { value: "all", label: "All" },
              { value: "allow", label: "Allowed" },
              { value: "deny", label: "Blocked" },
            ]}
          />
          <InputGroup className="h-8 w-44">
            <InputGroupAddon>
              <Search />
            </InputGroupAddon>
            <InputGroupInput
              type="search"
              value={search}
              onChange={(event) => {
                setSearch(event.target.value);
                commitSearch(event.target.value);
              }}
              placeholder="Search"
              aria-label={`Search ${copy.title.toLowerCase()}`}
            />
          </InputGroup>
        </>
      }
    >
      {!data ? (
        <div className="h-52" />
      ) : data.events.length === 0 ? (
        <SectionEmpty>{copy.empty}</SectionEmpty>
      ) : (
        <Rows events={data.events} source={source} busy={query.isFetching} />
      )}
      {data ? <Pages data={data} cursors={cursors} setCursors={setCursors} /> : null}
    </SectionCard>
  );
}

function Rows({
  events,
  source,
  busy,
}: {
  events: NetworkEvent[];
  source: "dns" | "proxy";
  busy: boolean;
}) {
  const canAct = useOptionalDnsManagement() !== null;
  if (source === "dns")
    return <ActivityTable events={events} busy={busy} canAct={canAct} oneDevice />;
  // Proxy rows have no DNS details to expand and no DNS rule to change.
  return (
    <ul className="divide-y divide-border/50" aria-busy={busy}>
      {events.map((event) => (
        <li key={event.id} className="flex items-center gap-4 px-5 py-2.5 text-sm">
          <span className="min-w-0 flex-1 truncate">{event.subject}</span>
          {event.effect === "deny" ? (
            <span className="shrink-0 text-destructive" title={event.reason}>
              Blocked
            </span>
          ) : null}
          <span className="w-20 shrink-0 text-right text-muted-foreground tabular-nums">
            <TimeAgo iso={event.at} />
          </span>
        </li>
      ))}
    </ul>
  );
}

function Pages({
  data,
  cursors,
  setCursors,
}: {
  data: EventsPage;
  cursors: string[];
  setCursors: (cursors: string[]) => void;
}) {
  if (cursors.length === 0 && !data.hasMore) return null;
  const first = cursors.length * PAGE + 1;
  return (
    <div className="flex items-center justify-between gap-3 px-5 py-2.5">
      <span aria-live="polite" className="text-sm text-muted-foreground tabular-nums">
        {data.events.length > 0
          ? `${first.toLocaleString()}–${(first + data.events.length - 1).toLocaleString()}`
          : null}
        {data.total == null ? null : ` of ${data.total.toLocaleString()}`}
      </span>
      <div className="flex gap-2">
        <Button
          variant="outline"
          size="sm"
          disabled={cursors.length === 0}
          onClick={() => setCursors(cursors.slice(0, -1))}
        >
          Previous
        </Button>
        <Button
          variant="outline"
          size="sm"
          disabled={!data.hasMore}
          onClick={() => {
            if (data.nextCursor) setCursors([...cursors, data.nextCursor]);
          }}
        >
          Next
        </Button>
      </div>
    </div>
  );
}
