import { Link } from "react-router-dom";
import { Activity, ArrowRight, Check, Filter, Users, Router } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/api";
import { dnsKeys } from "@/api/queries/dnsManagement";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { Spinner } from "@vantyr/ui/components/spinner";
import { useOverviewQuery } from "@/features/network/runtime/useRuntimeQueries";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { CoverageLimits } from "./CoverageLimits";
import { GatewayCard } from "./GatewayCard";
import { RevisionSummary } from "./RevisionSummary";
import { LocalDnsSetup } from "./LocalDnsSetup";

export function NetworkOverviewPage() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const query = useOverviewQuery();
  const status = useQuery({
    queryKey: dnsKeys.status(household.id),
    queryFn: () => api.dnsStatus(household.id),
    refetchInterval: 15000,
  });
  const version = status.data?.desired_version;
  const active =
    !!version &&
    status.data?.gateways.some(
      (server) =>
        server.status?.applied?.config_version === version &&
        !server.status.applied.last_error &&
        status.dataUpdatedAt - Date.parse(server.status.received_at) < 120000 &&
        server.status.sources.some(
          (list) =>
            ["fresh", "stale", "failed_with_last_good"].includes(list.download) &&
            (list.rule_count ?? 0) > 0,
        ),
    );
  const links = [
    ...(isAdmin ? [{ to: "/network/router", label: "Router", icon: Router }] : []),
    ...(isAdmin ? [{ to: "/network/blocking", label: "Blocking", icon: Filter }] : []),
    ...(isAdmin ? [{ to: "/network/clients", label: "Devices & applications", icon: Users }] : []),
    { to: "/network/household", label: "People", icon: Users },
    { to: "/network/activity", label: "Query log", icon: Activity },
  ];
  return (
    <div className="space-y-6">
      <SettingsPageHeader title="Your home" />
      {isAdmin ? <LocalDnsSetup household={household.id} /> : null}
      <NetworkPolicyStatus status={status} active={active} version={version} />
      <div className="divide-y divide-border rounded-xl border border-border">
        {links.map(({ to, label, icon: Icon }) => (
          <Link
            key={to}
            to={to}
            className="flex min-h-16 items-center gap-3 px-4 py-4 text-sm font-medium hover:bg-muted/40 focus-visible:outline-2 focus-visible:outline-ring focus-visible:outline-offset-2"
          >
            <Icon className="size-5 text-muted-foreground" aria-hidden="true" />
            <span className="flex-1">{label}</span>
            <ArrowRight className="size-4 text-muted-foreground" aria-hidden="true" />
          </Link>
        ))}
      </div>
      <details className="text-sm">
        <summary className="cursor-pointer text-muted-foreground">Connection details</summary>
        <div className="mt-5 space-y-6">
          {isAdmin ? <LocalDnsSetup household={household.id} advanced /> : null}
          {query.isPending ? (
            <Spinner />
          ) : query.isError ? (
            <button type="button" onClick={() => void query.refetch()} className="underline">
              Retry connection status
            </button>
          ) : query.data.state === "ready" ? (
            <>
              <RevisionSummary revisions={query.data.data.revisions} />
              {query.data.data.gateways.map((server) => (
                <GatewayCard key={server.id} gateway={server} />
              ))}
            </>
          ) : (
            <p className="text-muted-foreground">Connection status unavailable</p>
          )}
          <CoverageLimits />
        </div>
      </details>
    </div>
  );
}

function NetworkPolicyStatus({
  status,
  active,
  version,
}: {
  status: import("@tanstack/react-query").UseQueryResult<
    import("../../../api/types").DnsStatusView,
    Error
  >;
  active: boolean | undefined;
  version: number | null | undefined;
}) {
  return (
    <div role="status" className="flex items-center gap-2 text-sm">
      {status.isPending ? <Spinner /> : active ? <Check className="size-4 text-success" /> : null}
      <span className={active ? "text-success" : "text-muted-foreground"}>
        {status.isPending
          ? "Checking protection…"
          : status.isError
            ? "Status unavailable"
            : active
              ? "Blocking active"
              : version
                ? "Waiting for protection status"
                : "Choose your protection"}
      </span>
    </div>
  );
}
