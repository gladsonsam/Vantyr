import { NavLink, Outlet } from "react-router-dom";
import {
  Activity,
  Database,
  Filter,
  Globe,
  History,
  PanelTop,
  SlidersHorizontal,
} from "lucide-react";
import { SettingsNavLinks } from "@/features/settings/components/SettingsLayout";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin, useNetworkAdminQuery } from "@/features/network/access/useNetworkAdmin";
import { NetworkArea } from "@/features/network/NetworkLayout";
import { useNetworkRuntime } from "@/features/network/runtime/NetworkRuntimeSource";
import { Spinner } from "@vantyr/ui/components/spinner";
import { DnsManagementProvider } from "./dnsManagementContext";

const STATUS = { id: "status", to: "/network/dns", label: "Overview", icon: Activity } as const;
/** The existing Activity page, opened on DNS lookups. It lives under Network, not under DNS. */
const QUERY_LOG = {
  id: "query-log",
  to: "/network/activity",
  label: "Query log",
  icon: History,
} as const;
/** Administrators only: these edit the saved DNS configuration. */
const MANAGE = [
  { id: "lists", to: "/network/dns/filters", label: "Filter lists", icon: Filter },
  { id: "services", to: "/network/dns/services", label: "Blocked services", icon: Globe },
  { id: "settings", to: "/network/dns/settings", label: "DNS settings", icon: Database },
  { id: "block-page", to: "/network/dns/block-page", label: "Block page", icon: PanelTop },
  { id: "other", to: "/network/dns/other", label: "Other settings", icon: SlidersHorizontal },
] as const;

function DnsNav() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const items = isAdmin ? [STATUS, QUERY_LOG, ...MANAGE] : [STATUS, QUERY_LOG];
  return (
    <SettingsNavLinks
      items={items}
      label="DNS sections"
      // Administrators use the Network Activity page; a person with only the events permission uses the
      // household-addressed one. Both honour `source=dns`.
      hrefFor={(item) =>
        item.id === "query-log"
          ? isAdmin
            ? `${item.to}?source=dns`
            : `${item.to}/${household.id}?source=dns`
          : item.to
      }
    />
  );
}

export function DnsManagementOutlet() {
  const household = useNetworkHousehold();
  const access = useNetworkAdminQuery(household.id);
  const runtime = useNetworkRuntime();
  if (access.isPending)
    return (
      <div className="flex items-center gap-2 py-8 text-sm text-muted-foreground">
        <Spinner />
        Checking access…
      </div>
    );
  if (!access.isSuccess) return <Outlet />;
  // Keyed by source and household so a draft, a conflict or a request never carries over.
  return (
    <DnsManagementProvider key={`${runtime.scope}:${household.id}`} householdId={household.id}>
      <Outlet />
    </DnsManagementProvider>
  );
}

/** DNS has its own place in the sidebar: lists, services and settings as sub-pages, not one long page. */
export function DnsLayout() {
  return (
    <NetworkArea
      title="DNS"
      description="Filter lists, blocked services and resolver settings for the household’s DNS gateways."
      nav={<DnsNav />}
      outlet={<DnsManagementOutlet />}
    />
  );
}

/** DNS settings live inside the shared Network frame. */
export function DnsSettingsOutlet() {
  return (
    <div className="space-y-6">
      <nav
        aria-label="DNS settings"
        className="flex flex-wrap gap-x-5 gap-y-2 border-b border-border pb-3 text-sm"
      >
        {[
          ["", "Overview"],
          ["filters", "Filters"],
          ["settings", "DNS settings"],
          ["devices", "Devices"],
          ["records", "Local records"],
          ["services", "Blocked services"],
        ].map(([path, label]) => (
          <NavLink
            key={path}
            end
            to={path ? `/network/dns/${path}` : "/network/dns"}
            className={({ isActive }) =>
              isActive
                ? "font-medium text-foreground"
                : "text-muted-foreground hover:text-foreground"
            }
          >
            {label}
          </NavLink>
        ))}
        <NavLink
          to="/network/activity?source=dns"
          className="text-muted-foreground hover:text-foreground"
        >
          Query log
        </NavLink>
      </nav>
      <Outlet />
    </div>
  );
}
