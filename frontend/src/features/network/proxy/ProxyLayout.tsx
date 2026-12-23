import { Link, Outlet, useLocation } from "react-router-dom";
import { useProxyQuery } from "@/features/network/runtime/useRuntimeQueries";
import { cn } from "@/lib/utils";

const TABS = [
  { to: "/network/proxy", label: "Devices" },
  { to: "/network/web-requests", label: "Web requests" },
  { to: "/network/proxy/sign-in", label: "Sign-in" },
];
const INSPECTION = { to: "/network/proxy/inspection", label: "HTTPS inspection" };

/** Everything about web protection for administrators, including what people opened. */
export function WebProtectionTabs() {
  const { pathname } = useLocation();
  const here = pathname.replace(/\/$/, "");
  const proxy = useProxyQuery();
  // A server that can't inspect secure traffic has nothing to show or switch on there.
  const canInspect = proxy.data?.state === "ready" && proxy.data.data.inspection.state === "ready";
  return (
    <nav aria-label="Web protection" className="overflow-x-auto border-b [scrollbar-width:none]">
      <div className="flex sm:gap-1">
        {(canInspect ? [...TABS, INSPECTION] : TABS).map((tab) => (
          <Link
            key={tab.to}
            to={tab.to}
            aria-current={here === tab.to ? "page" : undefined}
            className={cn(
              "flex h-10 shrink-0 items-center border-b-2 px-2 text-sm font-medium outline-none focus-visible:bg-muted/60 sm:px-3.5",
              here === tab.to
                ? "border-primary text-primary"
                : "border-transparent text-muted-foreground hover:text-foreground",
            )}
          >
            {tab.label}
          </Link>
        ))}
      </div>
    </nav>
  );
}

export function ProxySettingsOutlet() {
  return (
    <div className="space-y-6">
      <WebProtectionTabs />
      <Outlet />
    </div>
  );
}
