import { Alert, AlertTitle, AlertDescription } from "@vantyr/ui/components/alert";
import { forEachConcurrent } from "@/lib/forEachConcurrent";
import { useState } from "react";
import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { ArrowDown, ArrowUp, Pause, Play, RefreshCw } from "lucide-react";
import { ApplicationUsage, DnsActivityHistory } from "./NetworkActivityCharts";
import { Button } from "@vantyr/ui/components/button";
import { get, postJsonRes, errorText } from "@/api/client";
import {
  routerObservationsSchema,
  type RouterApplication,
  type RouterObservedClient,
} from "@/api/endpoints/routerObservations";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { useDevice } from "../deviceContext";
import { TimeAgo } from "@/features/network/components/TimeAgo";

function trafficBytes(n: number): string {
  if (n < 1000) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = n / 1000,
    unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit++;
  }
  return `${value.toLocaleString(undefined, { maximumFractionDigits: 1 })} ${units[unit]}`;
}
export function ApplicationTraffic({ apps }: { apps: RouterApplication[] }) {
  return <ApplicationUsage apps={apps} />;
}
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
export function AddressDnsActivity({
  home,
  device,
  live = true,
  agentId,
}: {
  home: string;
  device?: RouterObservedClient;
  agentId?: string;
  live?: boolean;
}) {
  const q = useQuery({
    queryKey: ["network", home, "address-dns", agentId ?? device?.device_id],
    queryFn: async () =>
      dnsSchema.parse(
        await get(
          agentId
            ? `/network/households/${home}/agent-observations/${agentId}/dns`
            : `/network/households/${home}/router-observations/devices/${device?.device_id}/dns`,
        ),
      ),
    enabled: !!home && (!!agentId || (!!device?.device_id && !!device.address)),
    retry: false,
    refetchInterval: live ? 15000 : false,
  });
  if (!agentId && !device?.address)
    return (
      <p className="py-6 text-sm text-muted-foreground">
        No current network address is available for this device.
      </p>
    );
  if (q.isPending)
    return (
      <section className="min-h-64 space-y-4">
        <h3 className="font-semibold">DNS activity</h3>
        <div className="h-48 animate-pulse rounded-xl bg-muted/30" />
      </section>
    );
  if (q.isError && !q.data)
    return (
      <section className="min-h-64 space-y-3">
        <h3 className="font-semibold">DNS activity</h3>
        <Alert role="status">
          <AlertTitle>DNS activity unavailable</AlertTitle>
          <AlertDescription>{errorText(q.error)}</AlertDescription>
          <Button variant="outline" size="sm" onClick={() => q.refetch()}>
            Try again
          </Button>
        </Alert>
      </section>
    );
  return (
    <div className="relative min-h-64">
      <DnsActivityHistory
        events={q.data!.events}
        truncated={q.data!.truncated}
        address={q.data!.addresses?.join(", ") ?? q.data!.address}
      />
      {q.isError ? (
        <Alert
          role="status"
          className="absolute bottom-3 right-3 z-10 max-h-40 w-72 max-w-full overflow-auto shadow-lg"
        >
          <AlertTitle>Showing saved DNS activity</AlertTitle>
          <AlertDescription>{errorText(q.error)}</AlertDescription>
          <Button variant="outline" size="sm" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </Alert>
      ) : null}
    </div>
  );
}

export function RouterDeviceActivity({ deviceId }: { deviceId: string }) {
  const grouped = useDevice();
  const memberIds = new Set(grouped.members?.map((member) => member.id) ?? [deviceId]);
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const [live, setLive] = useState(true);
  const qc = useQueryClient();
  const q = useQuery({
    queryKey: ["network", home, "router-observations"],
    queryFn: async () =>
      routerObservationsSchema.parse(await get(`/network/households/${home}/router-observations`)),
    enabled: !!home,
    refetchInterval: live ? 30000 : false,
    retry: false,
  });
  const { observations, site, device, trafficAvailable } = summarizeRouterActivity(
    q.data?.sites ?? [],
    memberIds,
    deviceId,
  );
  const refresh = useMutation({
    mutationFn: async () => {
      const connections = new Set(observations.map(({ site: source }) => source.connection_id));
      await forEachConcurrent([...connections], (connection) =>
        postJsonRes(`/network/households/${home}/controllers/${connection}/observe`, {}),
      );
    },
    onSettled: () => qc.invalidateQueries({ queryKey: ["network", home] }),
  });
  if (q.isPending) return <div className="min-h-64 animate-pulse rounded-xl bg-muted/30" />;
  if (!site || !device)
    return <NoRouterActivity error={q.error} onRetry={() => void q.refetch()} />;
  const down = device.applications.reduce((n, a) => n + a.received_bytes, 0),
    up = device.applications.reduce((n, a) => n + a.transmitted_bytes, 0);
  return (
    <section className="space-y-6" aria-label="Device network activity">
      <RouterActivityToolbar
        trafficAvailable={trafficAvailable}
        device={device}
        down={down}
        up={up}
        setLive={setLive}
        live={live}
        refresh={refresh}
      />
      <div className="h-20 overflow-auto" aria-live="polite">
        <RouterActivityError queryError={q.error} refreshError={refresh.error} />
      </div>
      <div className="flex flex-wrap gap-2 text-xs text-muted-foreground">
        <span>
          {site.stale ? "Saved router data / " : "Updated "}
          <TimeAgo iso={site.observed_at} />
        </span>
        <span>/ UniFi classification, not decrypted browsing history</span>
      </div>
      <nav
        aria-label="Activity sections"
        className="flex flex-wrap gap-x-5 gap-y-2 border-b border-border pb-3 text-sm font-medium"
      >
        <a
          href="#applications"
          className="text-muted-foreground underline-offset-4 hover:text-foreground hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >
          Applications
        </a>
        <a
          href="#dns-activity"
          className="text-muted-foreground underline-offset-4 hover:text-foreground hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >
          DNS activity
        </a>
        <span className="ml-auto text-xs font-normal text-muted-foreground">
          24h traffic / recent DNS
        </span>
      </nav>
      <div className="space-y-10">
        {!trafficAvailable ? (
          <section className="space-y-3">
            <h3 className="font-semibold">Applications</h3>
            <p className="text-sm text-muted-foreground">
              Application traffic is unavailable from this router.
            </p>
          </section>
        ) : (
          <ApplicationTraffic apps={device.applications} />
        )}
        {!grouped.agentNetwork?.length ? (
          <AddressDnsActivity key={deviceId} home={home} device={device} live={live} />
        ) : null}
      </div>
    </section>
  );
}

function NoRouterActivity({ error, onRetry }: { error: Error | null; onRetry: () => void }) {
  return (
    <section className="min-h-64">
      <Alert role="status">
        <AlertTitle>
          {error ? "Router activity unavailable" : "No recent router activity"}
        </AlertTitle>
        {error ? <AlertDescription>{errorText(error)}</AlertDescription> : null}
        <Button variant="outline" size="sm" onClick={onRetry}>
          Try again
        </Button>
      </Alert>
    </section>
  );
}

function RouterActivityError({
  queryError,
  refreshError,
}: {
  queryError: Error | null;
  refreshError: Error | null;
}) {
  const error = refreshError ?? queryError;
  if (!error) return null;
  return (
    <Alert role="status">
      <AlertTitle>{queryError ? "Showing saved router activity" : "Refresh failed"}</AlertTitle>
      <AlertDescription>{errorText(error)}</AlertDescription>
    </Alert>
  );
}

function RouterActivityToolbar({
  trafficAvailable,
  device,
  down,
  up,
  setLive,
  live,
  refresh,
}: {
  trafficAvailable: boolean;
  device: {
    device_id: string;
    address: string | null;
    applications: {
      application_id: number;
      category_id: number;
      name: string | null;
      received_bytes: number;
      transmitted_bytes: number;
      category_name?: string | null | undefined;
    }[];
    id: string;
    canonical_key: string;
    label: string;
    network_id: string | null;
    wired: boolean | null;
    last_seen: number | null;
  };
  down: number;
  up: number;
  setLive: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  live: boolean;
  refresh: import("@tanstack/react-query").UseMutationResult<void, Error, void, unknown>;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      {trafficAvailable && device.applications.length > 0 ? (
        <div className="grid min-w-0 flex-1 basis-80 grid-cols-2 divide-x divide-border rounded-xl bg-muted/25 py-4">
          <div className="flex min-w-0 items-center gap-3 px-4">
            <div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-info/10 text-info">
              <ArrowDown className="size-6" aria-hidden="true" />
            </div>
            <div>
              <span className="block text-xs font-medium text-muted-foreground">Downloaded</span>
              <strong className="block text-2xl font-semibold tabular-nums tracking-tight">
                {trafficBytes(down)}
              </strong>
            </div>
          </div>
          <div className="flex min-w-0 items-center gap-3 px-4">
            <div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-violet-400/10 text-violet-400">
              <ArrowUp className="size-6" aria-hidden="true" />
            </div>
            <div>
              <span className="block text-xs font-medium text-muted-foreground">Uploaded</span>
              <strong className="block text-2xl font-semibold tabular-nums tracking-tight">
                {trafficBytes(up)}
              </strong>
            </div>
          </div>
        </div>
      ) : null}
      <div className="flex items-center gap-1">
        <Button
          variant="ghost"
          size="sm"
          onClick={() => setLive(!live)}
          aria-pressed={live}
          aria-label={live ? "Pause live DNS updates" : "Resume live DNS updates"}
        >
          {live ? (
            <Pause className="size-3.5" aria-hidden="true" />
          ) : (
            <Play className="size-3.5" aria-hidden="true" />
          )}
          {live ? "Live" : "Paused"}
        </Button>
        <Button
          variant="outline"
          size="sm"
          disabled={refresh.isPending}
          onClick={() => refresh.mutate()}
        >
          <RefreshCw
            className={`size-3.5 ${refresh.isPending ? "animate-spin" : ""}`}
            aria-hidden="true"
          />
          Refresh
        </Button>
      </div>
    </div>
  );
}

type RouterActivitySite = import("zod").infer<typeof routerObservationsSchema>["sites"][number];
function summarizeRouterActivity(
  sites: RouterActivitySite[],
  memberIds: Set<string>,
  deviceId: string,
) {
  // Each original identity contributes once, even if two saved router sites mention it.
  const matches = new Map<string, { site: RouterActivitySite; client: RouterObservedClient }>();
  for (const candidate of [...sites].sort(
    (a, b) => Date.parse(b.observed_at) - Date.parse(a.observed_at),
  )) {
    for (const client of candidate.snapshot.clients) {
      if (client.device_id && memberIds.has(client.device_id) && !matches.has(client.device_id))
        matches.set(client.device_id, { site: candidate, client });
    }
  }
  const observations = [...matches.values()];
  const site = observations[0]?.site;
  const first = observations[0]?.client;
  const apps = new Map<string, RouterApplication>();
  for (const { site: source, client } of observations) {
    if (source.snapshot.traffic_status !== "available") continue;
    for (const app of client.applications) {
      const key = `${app.category_id}:${app.application_id}`;
      const previous = apps.get(key);
      apps.set(
        key,
        previous
          ? {
              ...previous,
              received_bytes: previous.received_bytes + app.received_bytes,
              transmitted_bytes: previous.transmitted_bytes + app.transmitted_bytes,
            }
          : { ...app },
      );
    }
  }
  const device = first
    ? {
        ...first,
        device_id: deviceId,
        address: observations.find(({ client }) => client.address)?.client.address ?? null,
        applications: [...apps.values()],
      }
    : undefined;
  const trafficAvailable = observations.some(
    ({ site: source }) => source.snapshot.traffic_status === "available",
  );

  return { observations, site, device, trafficAvailable };
}

export function AgentDnsActivity() {
  const device = useDevice();
  const access = useNetworkAccess();
  if (!device.agentId || !device.agentNetwork?.length || access.state !== "ready") return null;
  return (
    <div className="min-h-64">
      <AddressDnsActivity home={access.household.id} agentId={device.agentId} />
    </div>
  );
}
