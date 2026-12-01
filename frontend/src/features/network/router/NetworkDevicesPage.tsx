import { forEachConcurrent } from "@/lib/forEachConcurrent";
import {
  ApplicationTraffic,
  AddressDnsActivity,
} from "@/features/devices/components/RouterDeviceActivity";
import { devicePresentation } from "@/features/devices/lib/deviceIcons";
import { useState } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { routerObservationsSchema as schema } from "@/api/endpoints/routerObservations";
import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { MonitorSmartphone, RefreshCw, Search, ChevronRight } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { get, postJsonRes, errorText } from "@/api/client";
import { useNetworkHousehold } from "../access/networkScope";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
function bytes(n: number) {
  if (n < 1000) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1000,
    i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${v.toLocaleString(undefined, { maximumFractionDigits: 1 })} ${units[i]}`;
}
export function NetworkDevicesPage() {
  const home = useNetworkHousehold();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [filter, setFilter] = useState("");
  const [params, setParams] = useSearchParams();
  const selected = params.get("device");
  const [tab, setTab] = useState<"devices" | "apps">("devices");
  const [siteIndex, setSiteIndex] = useState(0);
  const q = useQuery({
    queryKey: ["network", home.id, "router-observations"],
    queryFn: async () =>
      schema.parse(await get(`/network/households/${home.id}/router-observations`)),
    refetchInterval: 30000,
    retry: false,
  });
  const refresh = useMutation({
    mutationFn: async () => {
      const ids = [...new Set(q.data?.sites.map((s) => s.connection_id) ?? [])];
      if (!ids.length) {
        const r = z
          .object({ connections: z.array(z.object({ id: z.uuid() })) })
          .parse(await get(`/network/households/${home.id}/controllers`));
        ids.push(...r.connections.map((c) => c.id));
      }
      await forEachConcurrent(ids, (id) =>
        postJsonRes(`/network/households/${home.id}/controllers/${id}/observe`, {}),
      );
    },
    onSettled: () => qc.invalidateQueries({ queryKey: ["network", home.id] }),
  });
  const selectedSite = selected
    ? q.data?.sites.find((s) =>
        s.snapshot.clients.some((c) => c.canonical_key === selected || c.device_id === selected),
      )
    : undefined;
  const site = selectedSite ?? q.data?.sites[siteIndex] ?? q.data?.sites[0];
  const device = site?.snapshot.clients.find(
    (c) => c.canonical_key === selected || c.device_id === selected,
  );
  const clients =
    site?.snapshot.clients.filter((c) =>
      `${c.label} ${c.address ?? ""}`.toLowerCase().includes(filter.toLowerCase()),
    ) ?? [];
  return (
    <div className="space-y-6">
      <SettingsPageHeader title="Devices" />
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex gap-1" role="group" aria-label="Router observations">
          <Button
            variant={tab === "devices" ? "secondary" : "ghost"}
            onClick={() => setTab("devices")}
          >
            Devices{site ? ` / ${site.snapshot.clients.length}` : ""}
          </Button>
          <Button
            variant={tab === "apps" ? "secondary" : "ghost"}
            onClick={() => {
              setTab("apps");
              setParams({});
            }}
          >
            Applications
          </Button>
        </div>
        <Button variant="outline" disabled={refresh.isPending} onClick={() => refresh.mutate()}>
          {refresh.isPending ? <Spinner /> : <RefreshCw className="size-4" aria-hidden="true" />}
          Refresh
        </Button>
      </div>
      {refresh.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(refresh.error)}
        </p>
      ) : null}
      {q.isPending ? (
        <Spinner />
      ) : q.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(q.error)}
        </p>
      ) : !site ? (
        <div className="space-y-3 py-12 text-center">
          <MonitorSmartphone className="mx-auto size-8 text-muted-foreground" aria-hidden="true" />
          <p>Waiting for router observations</p>
          <p className="text-sm text-muted-foreground">Connect UniFi under Router, then refresh.</p>
        </div>
      ) : (
        <RouterObservations
          q={q}
          site={site}
          setSiteIndex={setSiteIndex}
          setParams={setParams}
          tab={tab}
          device={device}
          home={home}
          filter={filter}
          setFilter={setFilter}
          clients={clients}
          navigate={navigate}
        />
      )}
    </div>
  );
}

function RouterClientList({
  filter,
  setFilter,
  clients,
  navigate,
  setParams,
}: {
  filter: string;
  setFilter: import("react").Dispatch<import("react").SetStateAction<string>>;
  clients: import("@/api/endpoints/routerObservations").RouterObservedClient[];
  navigate: import("react-router").NavigateFunction;
  setParams: import("react-router").SetURLSearchParams;
}) {
  return (
    <>
      <label className="flex h-10 items-center gap-2 rounded-md border border-input px-3">
        <Search className="size-4 text-muted-foreground" aria-hidden="true" />
        <input
          aria-label="Find a device"
          placeholder="Find a device"
          className="min-w-0 flex-1 bg-transparent text-sm outline-none"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
      </label>
      <div className="divide-y divide-border">
        {clients.map((c) => {
          const Icon = devicePresentation("other", c.label).icon;
          return (
            <button
              key={c.canonical_key}
              onClick={() => {
                if (c.device_id) {
                  navigate(`/devices/${c.device_id}`);
                  return;
                }
                const id = c.canonical_key;
                setParams({ device: id });
              }}
              className="flex min-h-16 w-full items-center gap-3 py-3 text-left hover:bg-muted/30 focus-visible:outline-2 focus-visible:outline-ring"
            >
              <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <span className="block truncate text-sm font-medium">{c.label}</span>
                <span className="block text-xs tabular-nums text-muted-foreground">
                  {c.address ?? "Address not reported"}
                </span>
              </span>
              <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                {c.applications.length
                  ? bytes(
                      c.applications.reduce(
                        (n, a) => n + a.received_bytes + a.transmitted_bytes,
                        0,
                      ),
                    )
                  : "—"}
              </span>
              <ChevronRight className="size-4 text-muted-foreground" aria-hidden="true" />
            </button>
          );
        })}
      </div>
      {!clients.length ? (
        <p className="text-sm text-muted-foreground">No matching devices.</p>
      ) : null}
    </>
  );
}

function RouterObservations({
  q,
  site,
  setSiteIndex,
  setParams,
  tab,
  device,
  home,
  filter,
  setFilter,
  clients,
  navigate,
}: {
  q: import("@tanstack/react-query").UseQueryResult<z.infer<typeof schema>>;
  site: z.infer<typeof schema>["sites"][number];
  setSiteIndex: import("react").Dispatch<import("react").SetStateAction<number>>;
  setParams: import("react-router").SetURLSearchParams;
  tab: "devices" | "apps";
  device: import("@/api/endpoints/routerObservations").RouterObservedClient | undefined;
  home: import("../../../api/types").NetworkHousehold;
  filter: string;
  setFilter: import("react").Dispatch<import("react").SetStateAction<string>>;
  clients: import("@/api/endpoints/routerObservations").RouterObservedClient[];
  navigate: import("react-router").NavigateFunction;
}) {
  return (
    <>
      {q.data && q.data.sites.length > 1 ? (
        <select
          aria-label="Router site"
          className="h-10 rounded-md border border-input bg-background px-3 text-sm"
          value={site ? q.data.sites.indexOf(site) : 0}
          onChange={(e) => {
            setSiteIndex(Number(e.target.value));
            setParams({});
          }}
        >
          {q.data.sites.map((s, i) => (
            <option key={`${s.connection_id}:${s.site_id}`} value={i}>
              {s.router_label} / {s.site_id}
            </option>
          ))}
        </select>
      ) : null}
      <div className="flex flex-wrap justify-between gap-2 text-xs text-muted-foreground">
        <span>
          {site.stale ? "Router data is stale / " : ""}Updated{" "}
          {new Date(site.observed_at).toLocaleTimeString()}
        </span>
        <span>
          Traffic: {new Date(site.snapshot.window_start).toLocaleString()}–
          {new Date(site.snapshot.window_end).toLocaleTimeString()}
        </span>
      </div>
      {site.snapshot.traffic_status !== "available" ? (
        <p role="status" className="text-sm text-muted-foreground">
          {site.snapshot.traffic_status === "no_data"
            ? "UniFi has no application traffic for this period."
            : "Application traffic is unavailable from this router. Device discovery remains available."}
        </p>
      ) : null}
      {tab === "apps" ? (
        <ApplicationTraffic apps={site.snapshot.applications} />
      ) : device ? (
        <div className="space-y-6">
          <Button
            variant="ghost"
            onClick={() => {
              setParams({});
            }}
          >
            Back to devices
          </Button>
          <div>
            <h2 className="text-lg font-semibold">{device.label}</h2>
            <p className="text-sm text-muted-foreground">
              {device.address ?? "Address not reported"}
            </p>
          </div>
          <section>
            <h3 className="mb-2 font-medium">Application traffic</h3>
            <ApplicationTraffic apps={device.applications} />
          </section>
          <AddressDnsActivity home={home.id} device={device} />
        </div>
      ) : (
        <RouterClientList
          filter={filter}
          setFilter={setFilter}
          clients={clients}
          navigate={navigate}
          setParams={setParams}
        />
      )}
      {q.data?.truncated ? (
        <p className="text-xs text-muted-foreground">
          Some sites were omitted. Narrow the router selection.
        </p>
      ) : null}
      <p className="text-xs text-muted-foreground">
        UniFi traffic identification describes network activity, not decrypted page contents or time
        spent using an app.
      </p>
    </>
  );
}
