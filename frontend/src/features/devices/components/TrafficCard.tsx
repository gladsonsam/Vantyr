import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { errorText, get, postJsonRes } from "@/api/client";
import {
  routerObservationsSchema,
  type RouterApplication,
  type RouterObservedClient,
} from "@/api/endpoints/routerObservations";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionCard } from "@/components/common/SectionCard";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { forEachConcurrent } from "@/lib/forEachConcurrent";
import { cn } from "@/lib/utils";
import { useDevice } from "../deviceContext";
import {
  applicationBytes,
  applicationCategory,
  applicationGroups,
  applicationIcon,
  categoryColor,
  formatTraffic,
} from "../lib/networkActivityData";
import { ServiceIcon } from "./ServiceIcon";

const ROWS = 8;
const CATEGORIES = 6;

type Site = import("zod").infer<typeof routerObservationsSchema>["sites"][number];

/** What this device moved over the internet in the last day, by kind and by app, from the router. */
export function TrafficCard({ deviceId }: { deviceId: string }) {
  const device = useDevice();
  const memberIds = new Set(device.members?.map((member) => member.id) ?? [deviceId]);
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["network", home, "router-observations"],
    queryFn: async () =>
      routerObservationsSchema.parse(await get(`/network/households/${home}/router-observations`)),
    enabled: !!home,
    refetchInterval: 30_000,
    retry: false,
  });
  const { observations, site, applications } = deviceTraffic(query.data?.sites ?? [], memberIds);
  const refresh = useMutation({
    mutationFn: async () => {
      const connections = new Set(observations.map(({ site: source }) => source.connection_id));
      await forEachConcurrent([...connections], (connection) =>
        postJsonRes(`/network/households/${home}/controllers/${connection}/observe`, {}),
      );
    },
    onSettled: () => qc.invalidateQueries({ queryKey: ["network", home] }),
  });

  if (query.isError && !query.data)
    return (
      <ActionNotice
        title="Couldn’t load traffic from the router"
        action={<RetryButton onClick={() => void query.refetch()} />}
      >
        {errorText(query.error)}
      </ActionNotice>
    );
  // A router that does not report traffic per app has nothing to show here.
  if (!site || applications.length === 0) return null;
  const error = refresh.error ?? query.error;
  return (
    <SectionCard
      title="Traffic, last 24 hours"
      action={
        <>
          {site.stale ? (
            <span className="text-sm text-warning">
              From <TimeAgo iso={site.observed_at} />
            </span>
          ) : null}
          <Totals apps={applications} />
          <RefreshButton loading={refresh.isPending} onClick={() => refresh.mutate()} />
        </>
      }
      bodyClassName="space-y-5"
    >
      {error ? (
        <p role="alert" className="text-sm text-warning">
          Couldn’t refresh: {errorText(error)}
        </p>
      ) : null}
      <ApplicationTraffic apps={applications} />
    </SectionCard>
  );
}

function Totals({ apps }: { apps: RouterApplication[] }) {
  const down = apps.reduce((n, a) => n + a.received_bytes, 0);
  const up = apps.reduce((n, a) => n + a.transmitted_bytes, 0);
  return (
    <span className="flex items-center gap-4 text-sm font-medium tabular-nums">
      <span className="inline-flex items-center gap-1.5" title="Downloaded">
        <ArrowDown className="size-4 text-info" aria-label="Downloaded" />
        {formatTraffic(down)}
      </span>
      <span className="inline-flex items-center gap-1.5" title="Uploaded">
        <ArrowUp className="size-4 text-violet-400" aria-label="Uploaded" />
        {formatTraffic(up)}
      </span>
    </span>
  );
}

/** Each app by how much it moved; the bar and its legend filter the list by kind. */
export function ApplicationTraffic({ apps }: { apps: RouterApplication[] }) {
  const [category, setCategory] = useState<string | null>(null);
  const [showAll, setShowAll] = useState(false);
  const groups = applicationGroups(apps);
  const total = groups.reduce((n, g) => n + g.bytes, 0);
  const listed = groups
    .filter((g) => category === null || g.label === category)
    .flatMap((g) => g.rows)
    .sort((a, b) => applicationBytes(b) - applicationBytes(a));
  const max = Math.max(1, ...listed.map(applicationBytes));
  return (
    <>
      <div className="flex h-3 gap-0.5 overflow-hidden rounded-full" aria-hidden="true">
        {groups.map((g) => (
          <span
            key={g.label}
            title={`${g.label}, ${formatTraffic(g.bytes)}`}
            className={cn(
              "min-w-0.5 transition-opacity",
              category !== null && category !== g.label && "opacity-25",
            )}
            style={{ width: `${(g.bytes / total) * 100}%`, background: categoryColor(g.label) }}
          />
        ))}
      </div>
      <div role="group" aria-label="Filter by category" className="-mx-2 flex flex-wrap gap-1">
        {groups.slice(0, CATEGORIES).map((g) => (
          <button
            key={g.label}
            type="button"
            aria-pressed={category === g.label}
            onClick={() => {
              setCategory((previous) => (previous === g.label ? null : g.label));
              setShowAll(false);
            }}
            className={cn(
              "inline-flex h-9 cursor-pointer items-center gap-2 rounded-lg px-2 text-sm outline-none transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring",
              category === g.label && "bg-muted",
            )}
          >
            <span
              className="h-4 w-1 rounded-full"
              style={{ background: categoryColor(g.label) }}
              aria-hidden="true"
            />
            {g.label}
            <span className="text-muted-foreground tabular-nums">
              {Math.round((g.bytes / total) * 100)}%
            </span>
          </button>
        ))}
      </div>
      <ul className="grid gap-x-10 md:grid-cols-2">
        {(showAll ? listed : listed.slice(0, ROWS)).map((app) => (
          <ApplicationRow key={`${app.category_id}:${app.application_id}`} app={app} max={max} />
        ))}
      </ul>
      {listed.length > ROWS ? (
        <Button
          variant="ghost"
          size="sm"
          className="-ml-3 text-muted-foreground"
          onClick={() => setShowAll(!showAll)}
        >
          {showAll ? "Show fewer" : `Show all ${listed.length}`}
        </Button>
      ) : null}
    </>
  );
}

function ApplicationRow({ app, max }: { app: RouterApplication; max: number }) {
  const size = applicationBytes(app);
  const name = app.name ?? "Unknown app";
  return (
    <li
      className="flex items-center gap-3 py-2.5"
      title={`${formatTraffic(app.received_bytes)} down, ${formatTraffic(app.transmitted_bytes)} up`}
    >
      <ServiceIcon name={name} fallback={applicationIcon(app)} className="size-5 shrink-0" />
      <div className="min-w-0 flex-1 space-y-1.5">
        <div className="flex items-baseline justify-between gap-3 text-sm">
          <span className="truncate">{name}</span>
          <span className="shrink-0 text-muted-foreground tabular-nums">{formatTraffic(size)}</span>
        </div>
        <div className="h-1 overflow-hidden rounded-full bg-muted">
          <div
            className="h-full rounded-full"
            style={{
              width: `${(size / max) * 100}%`,
              background: categoryColor(applicationCategory(app)),
            }}
          />
        </div>
      </div>
    </li>
  );
}

/** This device's apps across every router site that saw it, each identity counted once. */
function deviceTraffic(sites: Site[], memberIds: Set<string>) {
  const matches = new Map<string, { site: Site; client: RouterObservedClient }>();
  for (const site of [...sites].sort(
    (a, b) => Date.parse(b.observed_at) - Date.parse(a.observed_at),
  )) {
    for (const client of site.snapshot.clients) {
      if (client.device_id && memberIds.has(client.device_id) && !matches.has(client.device_id))
        matches.set(client.device_id, { site, client });
    }
  }
  const observations = [...matches.values()];
  const apps = new Map<string, RouterApplication>();
  for (const { site, client } of observations) {
    if (site.snapshot.traffic_status !== "available") continue;
    for (const app of client.applications) {
      if (applicationBytes(app) === 0) continue;
      const key = `${app.category_id}:${app.application_id}`;
      const previous = apps.get(key);
      apps.set(key, {
        ...app,
        received_bytes: app.received_bytes + (previous?.received_bytes ?? 0),
        transmitted_bytes: app.transmitted_bytes + (previous?.transmitted_bytes ?? 0),
      });
    }
  }
  return { observations, site: observations[0]?.site, applications: [...apps.values()] };
}
