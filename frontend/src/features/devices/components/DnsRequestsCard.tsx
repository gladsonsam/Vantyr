import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { z } from "zod";
import { Globe, Search } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
import { errorText, get } from "@/api/client";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn } from "@/lib/utils";
import { useDevice } from "../deviceContext";
import {
  blockedReason,
  dnsDomainRows,
  dnsSeries,
  type DnsObservation,
} from "../lib/networkActivityData";
import { ServiceIcon } from "./ServiceIcon";

const dnsSchema = z.object({
  address: z.string(),
  addresses: z.array(z.string()).optional(),
  events: z.array(
    z.object({
      domain: z.string().nullable(),
      allow: z.boolean().nullable(),
      reason: z.string(),
      observed_at: z.string(),
    }),
  ),
  truncated: z.boolean(),
});

const ROWS = 8;
type Filter = "all" | "allowed" | "blocked";

/**
 * What this device looked up most recently, matched by the address it has now. Used for devices that
 * have no DNS profile of their own: `agent` finds them by their agent, `router` by the router's list.
 */
export function DnsRequestsCard({ by }: { by: "agent" | "router" }) {
  const device = useDevice();
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const id = by === "agent" ? device.agentId : device.deviceId;
  const known =
    by === "agent" ? Boolean(device.agentNetwork?.length) : Boolean(device.router?.address);
  return known && id ? <DnsRequests home={home} by={by} id={id} /> : null;
}

/** The same for a device that has no page of its own. */
export function DnsRequests({
  home,
  by,
  id,
}: {
  home: string;
  by: "agent" | "router";
  id: string;
}) {
  const source = by === "agent" ? "agent-observations" : "router-observations/devices";
  const query = useQuery({
    queryKey: ["network", home, "address-dns", id],
    queryFn: async () =>
      dnsSchema.parse(await get(`/network/households/${home}/${source}/${id}/dns`)),
    enabled: home !== "",
    retry: false,
    refetchInterval: 15_000,
  });
  if (query.isError && !query.data)
    return (
      <ActionNotice
        title="Couldn’t load DNS requests"
        action={<RetryButton onClick={() => void query.refetch()} />}
      >
        {errorText(query.error)}
      </ActionNotice>
    );
  if (!query.data || query.data.events.length === 0) return null;
  return <Requests events={query.data.events} failed={query.isError} />;
}

function Requests({ events, failed }: { events: DnsObservation[]; failed: boolean }) {
  const [filter, setFilter] = useState<Filter>("all");
  const [search, setSearch] = useState("");
  const [showAll, setShowAll] = useState(false);
  const rows = dnsDomainRows(events, filter, search);
  const blocked = events.filter((event) => event.allow === false).length;
  return (
    <SectionCard
      rows
      title="DNS requests"
      action={
        <>
          {blocked > 0 ? (
            <SegmentToggle<Filter>
              label="Show"
              value={filter}
              onChange={setFilter}
              options={[
                { value: "all", label: "All" },
                { value: "allowed", label: "Allowed" },
                { value: "blocked", label: "Blocked" },
              ]}
            />
          ) : null}
          <InputGroup className="h-8 w-44">
            <InputGroupAddon>
              <Search />
            </InputGroupAddon>
            <InputGroupInput
              type="search"
              aria-label="Search domains"
              placeholder="Search"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
            />
          </InputGroup>
        </>
      }
    >
      {failed ? (
        <p role="alert" className="px-5 py-3 text-sm text-warning">
          Couldn’t refresh. This is the last list we have.
        </p>
      ) : null}
      <RequestChart events={events} />
      {rows.length === 0 ? (
        <SectionEmpty>No matching requests</SectionEmpty>
      ) : (
        (showAll ? rows : rows.slice(0, ROWS)).map((row) => (
          <RequestRow key={JSON.stringify([row.domain, row.allow, row.reason])} row={row} />
        ))
      )}
      {rows.length > ROWS ? (
        <div className="px-2 py-2">
          <Button
            variant="ghost"
            size="sm"
            className="text-muted-foreground"
            onClick={() => setShowAll(!showAll)}
          >
            {showAll ? "Show fewer" : `Show all ${rows.length}`}
          </Button>
        </div>
      ) : null}
    </SectionCard>
  );
}

function RequestRow({ row }: { row: ReturnType<typeof dnsDomainRows>[number] }) {
  const blocked = row.allow === false;
  return (
    <div className="flex items-center gap-4 px-5 py-2.5 text-sm">
      <ServiceIcon name={row.domain ?? ""} domain fallback={Globe} className="size-4 shrink-0" />
      <span className="min-w-0 flex-1 truncate" title={row.domain ?? undefined}>
        {row.domain ?? "Unknown name"}
      </span>
      {blocked ? (
        <span className="shrink-0 text-destructive" title={blockedReason(row.reason)}>
          Blocked
        </span>
      ) : null}
      <span className="w-12 shrink-0 text-right text-muted-foreground tabular-nums">
        {row.count > 1 ? `${row.count}×` : ""}
      </span>
      <span className="hidden w-20 shrink-0 text-right text-muted-foreground tabular-nums sm:block">
        <TimeAgo iso={row.lastAt} />
      </span>
    </div>
  );
}

const time = (at: number) =>
  new Date(at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

function RequestChart({ events }: { events: DnsObservation[] }) {
  const series = dnsSeries(events);
  if (series.length < 2) return null;
  const max = Math.max(1, ...series.map((b) => b.allowed + b.blocked + b.unknown));
  return (
    <div className="px-5 pt-5 pb-4">
      <div
        role="img"
        aria-label={`${events.length} DNS requests between ${time(series[0].at)} and ${time(series[series.length - 1].end)}`}
        className="flex h-24 items-end gap-1.5"
      >
        {series.map((b) => {
          const total = b.allowed + b.blocked + b.unknown;
          return (
            <span
              key={b.at}
              title={`${time(b.at)}, ${total} requests${b.blocked ? `, ${b.blocked} blocked` : ""}`}
              className="flex h-full flex-1 flex-col justify-end gap-px"
            >
              <Bar share={b.blocked / max} className="bg-destructive" />
              <Bar share={(b.allowed + b.unknown) / max} className="bg-info" />
            </span>
          );
        })}
      </div>
      <div className="mt-2 flex justify-between text-xs text-muted-foreground tabular-nums">
        <span>{time(series[0].at)}</span>
        <span>{time(series[series.length - 1].end)}</span>
      </div>
    </div>
  );
}

function Bar({ share, className }: { share: number; className: string }) {
  if (share === 0) return null;
  return <span className={cn("rounded-[2px]", className)} style={{ height: `${share * 100}%` }} />;
}
