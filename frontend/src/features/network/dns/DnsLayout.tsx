import { Link, Outlet, useLocation } from "react-router-dom";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { NetworkArea } from "@/features/network/NetworkLayout";
import { cn } from "@/lib/utils";
import { DnsManagementScope } from "./DnsManagementScope";

/** `also` keeps a tab lit on the pages reached from it. Everything but the log is for administrators. */
const TABS = [
  { to: "/network/dns", label: "Query log", also: [] },
  { to: "/network/dns/redirects", label: "Redirects", also: [] },
  { to: "/network/dns/blocking", label: "Blocking", also: ["/network/dns/services"] },
  { to: "/network/dns/devices", label: "Devices", also: [] },
  {
    to: "/network/dns/settings",
    label: "Settings",
    also: ["/network/dns/status", "/network/dns/block-page", "/network/dns/other"],
  },
] as const;

function DnsTabs() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const { pathname } = useLocation();
  const here = pathname.replace(/\/$/, "");
  if (!isAdmin) return null;
  return (
    <nav aria-label="DNS" className="overflow-x-auto border-b [scrollbar-width:none]">
      <div className="flex sm:gap-1">
        {TABS.map((tab) => {
          const current = here === tab.to || tab.also.some((path) => path === here);
          return (
            <Link
              key={tab.to}
              to={tab.to}
              aria-current={current ? "page" : undefined}
              className={cn(
                "flex h-10 shrink-0 items-center border-b-2 px-2 text-sm font-medium outline-none sm:px-3.5 focus-visible:bg-muted/60",
                current
                  ? "border-primary text-foreground"
                  : "border-transparent text-muted-foreground hover:text-foreground",
              )}
            >
              {tab.label}
            </Link>
          );
        })}
      </div>
    </nav>
  );
}

export function DnsManagementOutlet() {
  const household = useNetworkHousehold();
  const { pathname } = useLocation();
  return (
    <DnsManagementScope
      householdId={household.id}
      // The query log only adds buttons when settings are available; it never waits for them.
      optional={/^\/network\/dns\/?$/.test(pathname)}
      quiet={/^\/network\/dns(\/redirects)?\/?$/.test(pathname)}
    >
      <Outlet />
    </DnsManagementScope>
  );
}

/** DNS has its own place in the sidebar: what was looked up, your redirects, and what is blocked. */
export function DnsLayout() {
  return (
    <NetworkArea
      title="DNS"
      description="See what your devices look up, send names where you want, and choose what to block."
      nav={<DnsTabs />}
      navPlacement="top"
      outlet={<DnsManagementOutlet />}
    />
  );
}
