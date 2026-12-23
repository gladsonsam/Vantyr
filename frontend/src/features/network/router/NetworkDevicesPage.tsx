import { useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { ArrowLeft, MonitorSmartphone, RefreshCw, Search } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { get, postJsonRes, errorText } from "@/api/client";
import {
  routerObservationsSchema as schema,
  type RouterApplication,
  type RouterObservedClient,
} from "@/api/endpoints/routerObservations";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { DnsRequests } from "@/features/devices/components/DnsRequestsCard";
import { ApplicationTraffic } from "@/features/devices/components/TrafficCard";
import { devicePresentation } from "@/features/devices/lib/deviceIcons";
import { SettingsPageHeader, SettingsRow } from "@/features/settings/components/SettingsLayout";
import { forEachConcurrent } from "@/lib/forEachConcurrent";
import { useNetworkHousehold } from "../access/networkScope";
import { BackLink } from "../dns/SettingRow";
import { PageLoading } from "../components/PageLoading";
import { TimeAgo } from "../components/TimeAgo";

type RouterSite = z.infer<typeof schema>["sites"][number];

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

interface SiteView {
  tab: "devices" | "apps";
  filter: string;
}

const NO_SITES: RouterSite[] = [];

/** What the household's routers last reported, and asking them again. */
function useRouterSites(home: string) {
  const qc = useQueryClient();
  const q = useQuery({
    queryKey: ["network", home, "router-observations"],
    queryFn: async () => schema.parse(await get(`/network/households/${home}/router-observations`)),
    refetchInterval: 30000,
    retry: false,
  });
  const refresh = useMutation({
    mutationFn: async () => {
      const ids = [...new Set(q.data?.sites.map((s) => s.connection_id) ?? [])];
      if (!ids.length) {
        const r = z
          .object({ connections: z.array(z.object({ id: z.uuid() })) })
          .parse(await get(`/network/households/${home}/controllers`));
        ids.push(...r.connections.map((c) => c.id));
      }
      await forEachConcurrent(ids, (id) =>
        postJsonRes(`/network/households/${home}/controllers/${id}/observe`, {}),
      );
    },
    onSettled: () => qc.invalidateQueries({ queryKey: ["network", home] }),
  });
  return { q, refresh };
}

/** The device in the address and the location it is at, else the location being looked at. */
function findSelected(
  sites: RouterSite[],
  selected: string | null,
  siteIndex: number,
): { site: RouterSite | undefined; device: RouterObservedClient | undefined } {
  if (selected !== null)
    for (const site of sites) {
      const device = site.snapshot.clients.find(
        (client) => client.canonical_key === selected || client.device_id === selected,
      );
      if (device) return { site, device };
    }
  return { site: sites[siteIndex] ?? sites[0], device: undefined };
}

/** Everything the router sees on the home network, and which applications use it. */
export function NetworkDevicesPage() {
  const home = useNetworkHousehold();
  const navigate = useNavigate();
  const [view, setView] = useState<SiteView>({ tab: "devices", filter: "" });
  const [params, setParams] = useSearchParams();
  const [siteIndex, setSiteIndex] = useState(0);
  const { q, refresh } = useRouterSites(home.id);
  const sites = q.data?.sites ?? NO_SITES;
  const { site, device } = findSelected(sites, params.get("device"), siteIndex);
  return (
    <div className="space-y-6">
      {device ? null : <BackLink to="/network/router">Router</BackLink>}
      <SettingsPageHeader
        title={device ? device.label : "Devices on your router"}
        actions={site ? <RefreshRouters refresh={refresh} /> : null}
      />
      {refresh.isError ? (
        <ActionNotice
          title="Couldn’t refresh from the router"
          action={<RetryButton pending={refresh.isPending} onClick={() => refresh.mutate()} />}
        >
          {errorText(refresh.error)}
        </ActionNotice>
      ) : null}
      {site ? null : <NothingToShow q={q} refresh={refresh} />}
      {site && q.isError ? (
        <ActionNotice
          title="Couldn’t refresh"
          action={<RetryButton onClick={() => void q.refetch()} />}
        />
      ) : null}
      {site ? <RouterDataNotices site={site} truncated={q.data?.truncated ?? false} /> : null}
      {site && device ? (
        <RouterDeviceDetail
          home={home.id}
          site={site}
          device={device}
          onBack={() => setParams({})}
        />
      ) : null}
      {site && !device ? (
        <SiteDevices
          sites={sites}
          site={site}
          view={view}
          onView={(patch) => setView((current) => ({ ...current, ...patch }))}
          onSite={(index) => {
            setSiteIndex(index);
            setParams({});
          }}
          onOpen={(client) =>
            client.device_id
              ? navigate(`/devices/${client.device_id}`)
              : setParams({ device: client.canonical_key })
          }
        />
      ) : null}
    </div>
  );
}

function SiteDevices({
  sites,
  site,
  view: { tab, filter },
  onView,
  onSite,
  onOpen,
}: {
  sites: RouterSite[];
  site: RouterSite;
  view: SiteView;
  onView: (patch: Partial<SiteView>) => void;
  onSite: (index: number) => void;
  onOpen: (client: RouterObservedClient) => void;
}) {
  const wanted = filter.toLowerCase();
  const clients = site.snapshot.clients.filter((c) =>
    `${c.label} ${c.address ?? ""}`.toLowerCase().includes(wanted),
  );
  return (
    <SectionCard rows label="Devices">
      <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3">
        <div className="flex flex-wrap items-center gap-2">
          <SegmentToggle
            label="Show"
            value={tab}
            onChange={(next) => onView({ tab: next })}
            options={[
              { value: "devices", label: `Devices ${site.snapshot.clients.length}` },
              { value: "apps", label: "Applications" },
            ]}
          />
          <SitePicker sites={sites} site={site} onPick={onSite} />
        </div>
        {tab === "devices" ? (
          <InputGroup className="w-full sm:w-56">
            <InputGroupAddon>
              <Search aria-hidden="true" />
            </InputGroupAddon>
            <InputGroupInput
              aria-label="Find a device"
              placeholder="Find a device"
              value={filter}
              onChange={(e) => onView({ filter: e.target.value })}
            />
          </InputGroup>
        ) : null}
      </div>
      {tab === "devices" ? (
        <RouterClientTable clients={clients} onOpen={onOpen} />
      ) : (
        <div className="p-5">
          <SiteApplications site={site} apps={site.snapshot.applications} />
        </div>
      )}
    </SectionCard>
  );
}

function RefreshRouters({ refresh }: Pick<ReturnType<typeof useRouterSites>, "refresh">) {
  return (
    <Button
      variant="outline"
      size="sm"
      disabled={refresh.isPending}
      onClick={() => refresh.mutate()}
    >
      {refresh.isPending ? <Spinner /> : <RefreshCw aria-hidden="true" />}
      Refresh
    </Button>
  );
}

/** Still loading, failed, or no router has reported anything. */
function NothingToShow({ q, refresh }: ReturnType<typeof useRouterSites>) {
  if (q.isPending) return <PageLoading />;
  if (q.isError)
    return (
      <LoadFailedCard
        message="Couldn’t load devices"
        detail={errorText(q.error)}
        onRetry={() => void q.refetch()}
      />
    );
  return <NoRouterDevices pending={refresh.isPending} onRefresh={() => refresh.mutate()} />;
}

function NoRouterDevices({ pending, onRefresh }: { pending: boolean; onRefresh: () => void }) {
  return (
    <EmptyState
      title="No devices yet"
      description="They appear once your router is connected."
      icon={<MonitorSmartphone />}
      iconVariant="icon"
      action={
        <div className="flex flex-wrap justify-center gap-2">
          <Button nativeButton={false} render={<Link to="/network/router" />}>
            Connect router
          </Button>
          <Button variant="outline" disabled={pending} onClick={onRefresh}>
            {pending ? <Spinner /> : null}
            Refresh
          </Button>
        </div>
      }
    />
  );
}

function RouterDataNotices({ site, truncated }: { site: RouterSite; truncated: boolean }) {
  return (
    <>
      {site.stale ? (
        <ActionNotice
          tone="warning"
          title={
            <>
              The router hasn’t answered since <TimeAgo iso={site.observed_at} />
            </>
          }
        />
      ) : null}
      {truncated ? <ActionNotice tone="info" title="Too many locations to show them all" /> : null}
    </>
  );
}

function SitePicker({
  sites,
  site,
  onPick,
}: {
  sites: RouterSite[];
  site: RouterSite;
  onPick: (index: number) => void;
}) {
  if (sites.length < 2) return null;
  const labels = sites.map((item) => item.router_label);
  return (
    <Select value={String(sites.indexOf(site))} onValueChange={(value) => onPick(Number(value))}>
      <SelectTrigger size="sm" aria-label="Location">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {sites.map((item, index) => {
          const shared = labels.filter((label) => label === item.router_label).length > 1;
          return (
            <SelectItem key={`${item.connection_id}:${item.site_id}`} value={String(index)}>
              {shared ? `${item.router_label}, ${item.site_id}` : item.router_label}
            </SelectItem>
          );
        })}
      </SelectContent>
    </Select>
  );
}

function clientBytes(client: RouterObservedClient): string | null {
  if (!client.applications.length) return null;
  return bytes(
    client.applications.reduce((n, app) => n + app.received_bytes + app.transmitted_bytes, 0),
  );
}

function RouterClientTable({
  clients,
  onOpen,
}: {
  clients: RouterObservedClient[];
  onOpen: (client: RouterObservedClient) => void;
}) {
  if (!clients.length) return <SectionEmpty>No matching devices</SectionEmpty>;
  return (
    <Table className="[&_td]:px-5 [&_th]:px-5">
      <TableHeader>
        <TableRow className="hover:bg-transparent">
          <TableHead className="w-full">Name</TableHead>
          <TableHead className="max-sm:hidden">Address</TableHead>
          <TableHead className="text-right">Last 24 hours</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {clients.map((client) => {
          const Icon = devicePresentation("other", client.label).icon;
          return (
            <TableRow
              key={client.canonical_key}
              className="cursor-pointer"
              onClick={() => onOpen(client)}
            >
              <TableCell className="max-w-0">
                <button
                  type="button"
                  onClick={(event) => {
                    event.stopPropagation();
                    onOpen(client);
                  }}
                  className="flex w-full min-w-0 items-center gap-3 rounded-sm text-left font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                  <span className="truncate" title={client.label}>
                    {client.label}
                  </span>
                </button>
              </TableCell>
              <TableCell className="text-muted-foreground max-sm:hidden">
                {client.address}
              </TableCell>
              <TableCell className="text-right text-muted-foreground">
                {clientBytes(client)}
              </TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}

/** Some routers report devices but not what they use. */
function SiteApplications({ site, apps }: { site: RouterSite; apps: RouterApplication[] }) {
  if (!["available", "no_data"].includes(site.snapshot.traffic_status))
    return <SectionEmpty>This router doesn’t report applications</SectionEmpty>;
  if (!apps.length) return <SectionEmpty>No application traffic in the last 24 hours</SectionEmpty>;
  return <ApplicationTraffic apps={apps} />;
}

/** A device only the router knows about, so it has no page of its own. */
function RouterDeviceDetail({
  home,
  site,
  device,
  onBack,
}: {
  home: string;
  site: RouterSite;
  device: RouterObservedClient;
  onBack: () => void;
}) {
  return (
    <>
      <Button variant="ghost" size="sm" className="-ml-2" onClick={onBack}>
        <ArrowLeft aria-hidden="true" />
        Devices
      </Button>
      {device.address ? (
        <SectionCard rows label="Device">
          <SettingsRow label="Address" layout="switch">
            <span className="text-sm">{device.address}</span>
          </SettingsRow>
        </SectionCard>
      ) : null}
      <SectionCard label="Applications">
        <SiteApplications site={site} apps={device.applications} />
      </SectionCard>
      {device.device_id && device.address ? (
        <DnsRequests home={home} by="router" id={device.device_id} />
      ) : null}
    </>
  );
}
