import { useContext, useMemo, type ReactNode } from "react";
import { Link, Outlet, useLocation } from "react-router-dom";
import {
  Activity,
  Bell,
  Home,
  KeyRound,
  LayoutDashboard,
  Network,
  ScrollText,
  Server,
  ShieldCheck,
  ShieldOff,
  Unplug,
  Router,
} from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api";
import { useBootstrapNetworkMutation, useEnrollmentContexts } from "@/api/queries/network";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SettingsArea, SettingsNavLinks } from "@/features/settings/components/SettingsLayout";
import { NetworkScopeContext, useNetworkHousehold } from "./access/networkScope";
import { useNetworkAdmin } from "./access/useNetworkAdmin";
import { useNetworkAccess } from "./access/useNetworkAccess";
import { createHttpRuntime } from "./runtime/httpRuntime";
import { NetworkRuntimeContext, unavailableRuntime } from "./runtime/NetworkRuntimeSource";

const SECTIONS = [
  { id: "overview", to: "/network", label: "Overview", icon: LayoutDashboard },
  { id: "policies", to: "/network/policies", label: "Policies", icon: ShieldCheck },
  { id: "gateways", to: "/network/gateways", label: "Gateways", icon: Server },
  { id: "requests", to: "/network/web-requests", label: "Web requests", icon: Activity },
  { id: "household", to: "/network/household", label: "People & devices", icon: Home },
  { id: "audit", to: "/network/audit", label: "Audit", icon: ScrollText },
] as const;

/** Administrators only: who may enroll their own devices (BYOD). */
const ACCESS_SECTION = {
  id: "access",
  to: "/network/access",
  label: "Access",
  icon: KeyRound,
} as const;

/** The longest matching path wins, so "/network" is only active on the overview itself. */
function SectionNav() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const { pathname } = useLocation();
  const primary = [
    SECTIONS[0],
    ...(isAdmin ? [{ id: "router", to: "/network/router", label: "Router", icon: Router }] : []),
    ...(isAdmin ? [{ id: "clients", to: "/network/clients", label: "Devices", icon: Home }] : []),
    { ...SECTIONS[4], label: "People" },
    SECTIONS[3],
    ...(isAdmin ? [{ id: "alerts", to: "/network/alerts", label: "Alerts", icon: Bell }] : []),
  ];
  const advanced = [
    { ...SECTIONS[2], label: "Connections" },
    ...(isAdmin ? [SECTIONS[1], SECTIONS[5], ACCESS_SECTION] : []),
  ];
  const advancedPage = advanced.some((item) => pathname.startsWith(item.to));
  return (
    <div className="space-y-4">
      <SettingsNavLinks items={primary} label="Network sections" />
      <details open={advancedPage || undefined} className="px-2">
        <summary className="cursor-pointer py-2 text-sm text-muted-foreground hover:text-foreground">
          Advanced
        </summary>
        <div className="mt-2">
          <SettingsNavLinks items={advanced} label="Advanced network settings" />
        </div>
      </details>
    </div>
  );
}

/** Admin-only, one time: creates the first household and the first `network_admin` grant. */
function SetupCard() {
  const bootstrap = useBootstrapNetworkMutation();
  return (
    <div className="mx-auto w-full max-w-lg rounded-xl border border-border/70 bg-card/10">
      <div className="space-y-5 p-6">
        <div className="flex items-center gap-3">
          <Network className="size-5 text-primary" aria-hidden="true" />
          <h2 className="text-lg font-medium">Set up Vantyr Network</h2>
        </div>
        <p className="text-sm text-muted-foreground">
          Set up your home so you can choose what to block and add your family’s devices.
        </p>
        <Button disabled={bootstrap.isPending} onClick={() => bootstrap.mutate("Home")}>
          {bootstrap.isPending ? <Spinner /> : null}Set up my home
        </Button>
        {bootstrap.isError ? (
          <p role="alert" className="text-sm text-destructive">
            {errorText(bootstrap.error)}
          </p>
        ) : null}
      </div>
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
        Enroll a device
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
  return (
    <NetworkArea
      title="Network"
      description="Manage your family’s internet in one place."
      nav={<SectionNav />}
    />
  );
}

/**
 * The shared frame for Network, DNS and Proxy: one access check and one household scope, then a section
 * nav beside the page. `nav` renders inside the household scope; `outlet` defaults to the child route.
 */
export function NetworkArea({
  title,
  description,
  nav,
  navPlacement = "side",
  outlet = <Outlet />,
}: {
  title: string;
  description: string;
  nav: ReactNode;
  /** "top" for a few sections in one row of tabs above the page. */
  navPlacement?: "side" | "top";
  outlet?: ReactNode;
}) {
  usePageHeader({ title, description });
  const access = useNetworkAccess();

  switch (access.state) {
    case "loading":
      return (
        <div className="flex items-center justify-center gap-2 rounded-xl bg-card py-12 text-sm text-muted-foreground">
          <Spinner /> Loading…
        </div>
      );
    case "unavailable":
      return (
        <EmptyState
          title="Vantyr Network isn’t available on this server"
          description="This server was built without the Network feature, so there is nothing to manage here."
          icon={<Unplug className="size-5" />}
          iconVariant="icon"
        />
      );
    case "denied":
      return (
        <>
          <EmptyState
            title="You don’t have access to Vantyr Network"
            description="Network access is granted separately from dashboard roles. Ask a network administrator to grant you access."
            icon={<ShieldOff className="size-5" />}
            iconVariant="icon"
          />
          <EnrollDeviceLink />
        </>
      );
    case "error":
      return (
        <LoadFailedCard
          message={`Couldn’t load Vantyr Network: ${access.message}`}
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
