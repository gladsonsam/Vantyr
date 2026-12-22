import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { ChevronRight, Filter, MonitorSmartphone, Router, Users } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/api";
import type { DnsStatusView } from "@/api/types";
import { dnsKeys } from "@/api/queries/dnsManagement";
import { networkQueries, useGatewayStatuses } from "@/api/queries/network";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { StatCard } from "@/components/common/StatCard";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { GatewayList } from "@/features/network/gateways/GatewayList";
import { useDnsStatsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { cn } from "@/lib/utils";
import { LocalDnsSetup } from "./LocalDnsSetup";

const FRESH_MS = 120_000;

/** Blocking is on once a DNS gateway runs the newest settings with at least one usable block list. */
function blockingIsActive(view: DnsStatusView, now: number): boolean {
  return view.gateways.some(
    (server) =>
      server.status?.applied?.config_version === view.desired_version &&
      !server.status.applied.last_error &&
      now - Date.parse(server.status.received_at) < FRESH_MS &&
      server.status.sources.some(
        (list) =>
          ["fresh", "stale", "failed_with_last_good"].includes(list.download) &&
          (list.rule_count ?? 0) > 0,
      ),
  );
}

function useBlockingState(household: string): { label: string; tone: string } {
  const status = useQuery({
    queryKey: dnsKeys.status(household),
    queryFn: () => api.dnsStatus(household),
    refetchInterval: 15000,
  });
  if (status.isPending) return { label: "Checking…", tone: "text-muted-foreground" };
  if (status.isError) return { label: "Unavailable", tone: "text-warning" };
  if (!status.data.desired_version) return { label: "Not set up", tone: "text-warning" };
  return blockingIsActive(status.data, status.dataUpdatedAt)
    ? { label: "On", tone: "text-success" }
    : { label: "Not running yet", tone: "text-warning" };
}

/** One thing in the home and how it is doing; opens the page where it is managed. */
function StateRow({
  to,
  icon: Icon,
  label,
  tone,
  children,
}: {
  to: string;
  icon: typeof Router;
  label: string;
  tone?: string;
  children: ReactNode;
}) {
  return (
    <Link
      to={to}
      className="flex items-center gap-3 px-5 py-3.5 text-sm outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
    >
      <Icon className={cn("size-4 shrink-0", tone ?? "text-muted-foreground")} aria-hidden="true" />
      <span className="w-24 shrink-0 font-medium">{label}</span>
      <span className={cn("min-w-0 flex-1 truncate", tone ?? "text-muted-foreground")}>
        {children}
      </span>
      <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
    </Link>
  );
}

function RouterRow({ household }: { household: string }) {
  const routers = useQuery({
    queryKey: ["network", household, "routers"],
    queryFn: () => api.networkRouters(household),
    retry: false,
  });
  if (routers.isPending) return null;
  const names = (routers.data?.connections ?? []).map((router) => router.label);
  return (
    <StateRow
      to="/network/router"
      icon={Router}
      label="Router"
      tone={names.length ? "text-success" : undefined}
    >
      {routerText(routers.isError, names)}
    </StateRow>
  );
}

function routerText(failed: boolean, names: string[]): string {
  if (failed) return "Unavailable";
  if (names.length === 0) return "Not connected";
  return names.length === 1 ? "Connected" : names.join(", ");
}

/** What the last day of DNS looked like. Left out until there is something to count. */
function TrafficStats() {
  const stats = useDnsStatsQuery({ range: "24h" });
  const data = stats.data?.state === "ready" ? stats.data.data : null;
  if (!data || data.observations === 0) return null;
  const share = Math.round((data.blockedObservations / data.observations) * 100);
  return (
    <div className="grid gap-4 sm:grid-cols-2">
      <StatCard
        label="Lookups, last 24 hours"
        value={data.observations.toLocaleString()}
        trend={data.series.map((point) => point.total)}
        hue="text-info"
      />
      <StatCard
        label="Blocked, last 24 hours"
        value={data.blockedObservations.toLocaleString()}
        delta={`${share}%`}
        trend={data.series.map((point) => point.blocked ?? 0)}
        hue="text-destructive"
      />
    </div>
  );
}

function Gateways({ household, isAdmin }: { household: string; isAdmin: boolean }) {
  const { statuses, isPending, isError } = useGatewayStatuses(household);
  if (isPending || isError) return null;
  return (
    <SectionCard
      rows
      title="Gateways"
      action={isAdmin ? <LocalDnsSetup household={household} advanced /> : null}
    >
      {statuses.length ? (
        <GatewayList statuses={statuses} />
      ) : (
        <SectionEmpty>No gateways yet</SectionEmpty>
      )}
    </SectionCard>
  );
}

/** How the home is doing at a glance: traffic, blocking, router, who and what is on it, gateways. */
export function NetworkOverviewPage() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const blocking = useBlockingState(household.id);
  const persons = useQuery(networkQueries.persons(household.id));
  const devices = useQuery(networkQueries.devices(household.id));
  const names = (persons.data?.persons ?? []).map((person) => person.display_name);
  const deviceCount = devices.data?.devices.length ?? 0;
  const failed = [persons, devices].filter((query) => query.isError);
  return (
    <div className="space-y-6">
      <SettingsPageHeader
        title={household.name}
        actions={isAdmin ? <LocalDnsSetup household={household.id} /> : null}
      />
      {failed.length ? (
        <ActionNotice
          title="Couldn’t load people and devices"
          action={<RetryButton onClick={() => failed.forEach((query) => void query.refetch())} />}
        />
      ) : null}
      <TrafficStats />
      <SectionCard rows label="Your home">
        <StateRow
          to={isAdmin ? "/network/dns/blocking" : "/network/dns"}
          icon={Filter}
          label="Blocking"
          tone={blocking.tone}
        >
          {blocking.label}
        </StateRow>
        {isAdmin ? <RouterRow household={household.id} /> : null}
        <StateRow
          to={isAdmin ? "/network/clients" : "/network/household"}
          icon={MonitorSmartphone}
          label="Devices"
        >
          {devices.data ? deviceCount : null}
        </StateRow>
        <StateRow to="/network/household" icon={Users} label="People">
          {persons.data ? names.join(", ") || "Nobody yet" : null}
        </StateRow>
      </SectionCard>
      <Gateways household={household.id} isAdmin={isAdmin} />
    </div>
  );
}
