import { Link, Outlet, useLocation } from "react-router-dom";
import { cn } from "@/lib/utils";

const TABS = [
  { to: "/network/proxy", label: "Devices" },
  { to: "/network/proxy/sign-in", label: "Sign-in" },
  { to: "/network/proxy/inspection", label: "HTTPS inspection" },
] as const;

/** Web protection's own pages. What people opened is under Web requests in the side nav. */
export function ProxySettingsOutlet() {
  const { pathname } = useLocation();
  const here = pathname.replace(/\/$/, "");
  return (
    <div className="space-y-6">
      <nav aria-label="Web protection" className="overflow-x-auto border-b [scrollbar-width:none]">
        <div className="flex sm:gap-1">
          {TABS.map((tab) => (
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
      <Outlet />
    </div>
  );
}
