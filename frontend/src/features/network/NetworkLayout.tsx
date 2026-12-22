import { PageOutlet } from "@/app/shell/PageOutlet";
import { useContext, useMemo, useState, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import {
  Activity,
  Bell,
  ChevronDown,
  Globe,
  KeyRound,
  LayoutDashboard,
  MonitorSmartphone,
  Network,
  ScrollText,
  Server,
  ShieldCheck,
  ShieldOff,
  Unplug,
  Router,
  Users,
} from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api";
import { useBootstrapNetworkMutation, useEnrollmentContexts } from "@/api/queries/network";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SettingsArea, SettingsNavLinks } from "@/features/settings/components/SettingsLayout";
import { NAV_ITEM } from "@/features/settings/components/settingsNav";
import { cn } from "@/lib/utils";
import { NetworkScopeContext, useNetworkHousehold } from "./access/networkScope";
import { useNetworkAdmin } from "./access/useNetworkAdmin";
import { useNetworkAccess } from "./access/useNetworkAccess";
import { PageLoading } from "./components/PageLoading";
import { createHttpRuntime } from "./runtime/httpRuntime";
import { NetworkRuntimeContext, unavailableRuntime } from "./runtime/NetworkRuntimeSource";

const GATEWAYS = { id: "gateways", to: "/network/gateways", label: "Gateways", icon: Server };

/** What is used day to day first. The overview sits at "/network", so it only wins when nothing else does. */
function primaryItems(isAdmin: boolean) {
  return [
    { id: "overview", to: "/network", label: "Overview", icon: LayoutDashboard },
    ...(isAdmin
      ? [
          { id: "router", to: "/network/router", label: "Router", icon: Router },
          { id: "clients", to: "/network/clients", label: "Devices", icon: MonitorSmartphone },
        ]
      : []),
    { id: "household", to: "/network/household", label: "People", icon: Users },
    { id: "requests", to: "/network/web-requests", label: "Web requests", icon: Activity },
    ...(isAdmin
      ? [
          { id: "alerts", to: "/network/alerts", label: "Alerts", icon: Bell },
          { id: "proxy", to: "/network/proxy", label: "Web protection", icon: Globe },
        ]
      : []),
  ];
}

function advancedItems(isAdmin: boolean) {
  if (!isAdmin) return [GATEWAYS];
  return [
    GATEWAYS,
    { id: "policies", to: "/network/policies", label: "Policies", icon: ShieldCheck },
    { id: "audit", to: "/network/audit", label: "Audit", icon: ScrollText },
    { id: "access", to: "/network/access", label: "Access", icon: KeyRound },
  ];
}

/** One list, so exactly one item is ever current; "Advanced" adds the rarely used pages to it. */
function SectionNav() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const { pathname } = useLocation();
  const [expanded, setExpanded] = useState(false);
  const advanced = advancedItems(isAdmin);
  const onAdvancedPage = advanced.some((item) => pathname.startsWith(item.to));
  const open = expanded || onAdvancedPage;
  const primary = primaryItems(isAdmin);
  return (
    <div className="flex items-center gap-1 max-lg:border-b lg:flex-col lg:items-stretch">
      <SettingsNavLinks items={open ? [...primary, ...advanced] : primary} label="Network" />
      {onAdvancedPage ? null : (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setExpanded(!expanded)}
          className={cn(NAV_ITEM, "w-auto shrink-0 outline-none focus-visible:ring-2 lg:w-full")}
        >
          <ChevronDown
            className={cn("size-4 shrink-0 transition-transform", open && "rotate-180")}
            aria-hidden="true"
          />
          {open ? "Less" : "Advanced"}
        </button>
      )}
    </div>
  );
}

/** Admin-only, one time: creates the first household and the first `network_admin` grant. */
function SetupCard() {
  const bootstrap = useBootstrapNetworkMutation();
  return (
    <div className="space-y-3">
      <EmptyState
        title="Set up your home network"
        description="Block websites and add your family’s devices."
        icon={<Network />}
        iconVariant="icon"
        action={
          <Button disabled={bootstrap.isPending} onClick={() => bootstrap.mutate("Home")}>
            {bootstrap.isPending ? <Spinner /> : null}Set up my home
          </Button>
        }
      />
      {bootstrap.isError ? (
        <p role="alert" className="text-center text-sm text-destructive">
          {errorText(bootstrap.error)}
        </p>
      ) : null}
    </div>
  );
}

/** Denied people who can still enroll their own devices get a small way in. */
function EnrollDeviceLink() {
  const contexts = useEnrollmentContexts();
  if (!contexts.data || contexts.data.contexts.length === 0) return null;
  return (
    <p className="mt-4 text-center text-sm">
      <Link
        to="/network/enroll"
        className="font-medium text-primary underline-offset-4 hover:underline"
      >
        Add your device
      </Link>
    </p>
  );
}

/**
 * Supplies the server-backed runtime (DNS events and statistics) for one household. When something
 * above already supplied a runtime (the demo environment), that one is kept.
 */
function HouseholdRuntime({ householdId, children }: { householdId: string; children: ReactNode }) {
  const inherited = useContext(NetworkRuntimeContext);
  const http = useMemo(() => createHttpRuntime(householdId), [householdId]);
  if (inherited !== unavailableRuntime) return <>{children}</>;
  return <NetworkRuntimeContext.Provider value={http}>{children}</NetworkRuntimeContext.Provider>;
}

/**
 * Layout route for the Network screens. It decides, from what the server returns, whether to show
 * the screens at all, and scopes them to one household.
 */
export function NetworkLayout() {
  return <NetworkArea title="Network" nav={<SectionNav />} />;
}

/**
 * The shared frame for Network, DNS and Proxy: one access check and one household scope, then a section
 * nav beside the page. `nav` renders inside the household scope; `outlet` defaults to the child route.
 */
export function NetworkArea({
  title,
  nav,
  navPlacement = "side",
  outlet = <PageOutlet />,
}: {
  title: string;
  nav: ReactNode;
  /** "top" for a few sections in one row of tabs above the page. */
  navPlacement?: "side" | "top";
  outlet?: ReactNode;
}) {
  usePageHeader({ title });
  const access = useNetworkAccess();

  switch (access.state) {
    case "loading":
      return <PageLoading />;
    case "unavailable":
      return (
        <EmptyState
          title="This server doesn’t include Network"
          icon={<Unplug />}
          iconVariant="icon"
        />
      );
    case "denied":
      return (
        <>
          <EmptyState
            title="You don’t have access to Network"
            description="Ask a network administrator to add you."
            icon={<ShieldOff />}
            iconVariant="icon"
          />
          <EnrollDeviceLink />
        </>
      );
    case "error":
      return (
        <LoadFailedCard
          message="Couldn’t load Network"
          detail={access.message}
          onRetry={access.retry}
        />
      );
    case "setup":
      return <SetupCard />;
    case "ready":
      return (
        <NetworkScopeContext.Provider value={access.household}>
          <HouseholdRuntime householdId={access.household.id}>
            {navPlacement === "top" ? (
              <div className="space-y-6">
                {nav}
                {outlet}
              </div>
            ) : (
              <SettingsArea nav={nav}>{outlet}</SettingsArea>
            )}
          </HouseholdRuntime>
        </NetworkScopeContext.Provider>
      );
  }
}
