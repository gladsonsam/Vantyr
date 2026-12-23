import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { ChevronRight, Filter, MonitorSmartphone, Router, Users } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/api";
import { useDnsManagement } from "@/api/queries/dnsManagement";
import { networkQueries } from "@/api/queries/network";
import { useSession } from "@/app/providers/useSession";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard } from "@/components/common/SectionCard";
import { StatCard } from "@/components/common/StatCard";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { blockingStatus } from "@/features/network/gateways/gatewayStatus";
import { useDnsGateways } from "@/features/network/gateways/useGatewayStatus";
import { blockedTrend, coveredSeries, statsSpanLabel } from "@/features/network/runtime/statsSpan";
import { useDnsStatsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { cn } from "@/lib/utils";
import { LocalDnsSetup } from "./LocalDnsSetup";

/** Whether blocking works right now, by the same status every gateway screen shows. */
function BlockingRow({ household, isAdmin }: { household: string; isAdmin: boolean }) {
  const { status, gateways } = useDnsGateways(household);
  const management = useDnsManagement(household, { enabled: isAdmin });
  const config = management.data?.desired?.config;
  const otherRules = Boolean(config?.selected_services.length || config?.runtime.custom_rules);
  const blocking = gateways
    ? blockingStatus(gateways, status.data?.desired_version ?? null, otherRules)
    : null;
  return (
    <StateRow
      to={isAdmin ? "/network/dns/blocking" : "/network/dns"}
      icon={Filter}
      label="Blocking"
      tone={blocking?.tone}
    >
      {blocking?.label ?? (status.isError ? "Unavailable" : "Checking…")}
      {blocking?.note ? <span className="text-warning">, {blocking.note}</span> : null}
    </StateRow>
  );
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

/** The last day of DNS, or as much of it as is kept. Left out until there is something to count. */
function TrafficStats() {
  const stats = useDnsStatsQuery({ range: "24h" }, true);
  const data = stats.data?.state === "ready" ? stats.data.data : null;
  if (!data || data.observations === 0) return null;
  const share = Math.round((data.blockedObservations / data.observations) * 100);
  const series = coveredSeries(data.series, data.window);
  return (
    <div className="grid gap-4 sm:grid-cols-2">
      <StatCard
        label={statsSpanLabel("Lookups", data.window)}
        value={data.observations.toLocaleString()}
        trend={series.length > 1 ? series.map((point) => point.total) : undefined}
        hue="text-info"
      />
      <StatCard
        label={statsSpanLabel("Blocked", data.window)}
        value={data.blockedObservations.toLocaleString()}
        delta={`${share}%`}
        trend={blockedTrend(series)}
        hue="text-destructive"
      />
    </div>
  );
}

/** How the home is doing at a glance: traffic, blocking, router, who and what is on it. */
export function NetworkOverviewPage() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const { user } = useSession();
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
        <BlockingRow household={household.id} isAdmin={isAdmin} />
        {isAdmin ? <RouterRow household={household.id} /> : null}
        <StateRow to="/" icon={MonitorSmartphone} label="Devices">
          {devices.data ? deviceCount : null}
        </StateRow>
        <StateRow
          to={user?.role === "admin" ? "/users" : "/network/household"}
          icon={Users}
          label="People"
        >
          {persons.data ? names.join(", ") || "Nobody yet" : null}
        </StateRow>
      </SectionCard>
    </div>
  );
}
