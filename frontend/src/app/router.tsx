import { lazy, type ReactNode } from "react";
import { Navigate, Route, Routes, useLocation, useParams } from "react-router-dom";
import { DashboardLayout } from "./DashboardLayout";
import { useSession } from "@/app/providers/useSession";
import { usePageHeader, type PageHeader } from "@/app/shell/usePageHeader";

const OverviewPage = lazy(() =>
  import("@/features/fleet/OverviewPage").then((m) => ({ default: m.OverviewPage })),
);
const AccountSettingsPage = lazy(() =>
  import("@/features/settings/AccountSettingsPage").then((m) => ({
    default: m.AccountSettingsPage,
  })),
);
const SettingsPage = lazy(() =>
  import("@/features/settings/SettingsPage").then((m) => ({ default: m.SettingsPage })),
);
const LogsPage = lazy(() =>
  import("@/features/logs/LogsPage").then((m) => ({ default: m.LogsPage })),
);
const RecallPage = lazy(() =>
  import("@/features/recall/RecallPage").then((m) => ({ default: m.RecallPage })),
);
const RulesPage = lazy(() =>
  import("@/features/rules/RulesPage").then((m) => ({ default: m.RulesPage })),
);
const GroupsPage = lazy(() =>
  import("@/features/groups/GroupsPage").then((m) => ({ default: m.GroupsPage })),
);
const DeviceLayout = lazy(() =>
  import("@/features/devices/DeviceLayout").then((m) => ({ default: m.DeviceLayout })),
);
const DeviceOverviewPage = lazy(() =>
  import("@/features/devices/pages/DeviceOverviewPage").then((m) => ({
    default: m.DeviceOverviewPage,
  })),
);
const AgentToolsRoute = lazy(() =>
  import("@/features/agent-detail/AgentToolsRoute").then((m) => ({ default: m.AgentToolsRoute })),
);
const DeviceDnsPage = lazy(() =>
  import("@/features/devices/pages/DeviceDnsPage").then((m) => ({ default: m.DeviceDnsPage })),
);
const DeviceProxyPage = lazy(() =>
  import("@/features/devices/pages/DeviceProxyPage").then((m) => ({ default: m.DeviceProxyPage })),
);
const NetworkLayout = lazy(() =>
  import("@/features/network/NetworkLayout").then((m) => ({ default: m.NetworkLayout })),
);
const NetworkOverviewPage = lazy(() =>
  import("@/features/network/overview/NetworkOverviewPage").then((m) => ({
    default: m.NetworkOverviewPage,
  })),
);
const NetworkDevicesPage = lazy(() =>
  import("@/features/network/router/NetworkDevicesPage").then((m) => ({
    default: m.NetworkDevicesPage,
  })),
);
const NetworkRouterPage = lazy(() =>
  import("@/features/network/router/NetworkRouterPage").then((m) => ({
    default: m.NetworkRouterPage,
  })),
);
const NetworkPoliciesPage = lazy(() =>
  import("@/features/network/policies/NetworkPoliciesPage").then((m) => ({
    default: m.NetworkPoliciesPage,
  })),
);
const DnsLayout = lazy(() =>
  import("@/features/network/dns/DnsLayout").then((m) => ({ default: m.DnsLayout })),
);
const DnsQueryLogPage = lazy(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => ({
    default: m.DnsQueryLogPage,
  })),
);
const WebRequestsPage = lazy(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => ({
    default: m.WebRequestsPage,
  })),
);
const NetworkBlockingPage = lazy(() =>
  import("@/features/network/blocking/NetworkBlockingPage").then((m) => ({
    default: m.NetworkBlockingPage,
  })),
);
const DnsStatusSubPage = lazy(() =>
  import("@/features/network/dns/DnsPages").then((m) => ({ default: m.DnsStatusPage })),
);

const DnsServicesPage = lazy(() =>
  import("@/features/network/dns/DnsPages").then((m) => ({ default: m.DnsServicesPage })),
);
const DnsSettingsPage = lazy(() =>
  import("@/features/network/dns/DnsPages").then((m) => ({ default: m.DnsSettingsPage })),
);
const DnsRedirectsPage = lazy(() =>
  import("@/features/network/dns/DnsRedirectsPage").then((m) => ({ default: m.DnsRedirectsPage })),
);
const DnsDevicesPage = lazy(() =>
  import("@/features/network/dns/DnsPages").then((m) => ({ default: m.DnsDevicesPage })),
);
const DnsBlockPage = lazy(() =>
  import("@/features/network/dns/DnsPages").then((m) => ({ default: m.DnsBlockPage })),
);
const DnsOtherPage = lazy(() =>
  import("@/features/network/dns/DnsOtherPage").then((m) => ({ default: m.DnsOtherPage })),
);
const ProxySettingsOutlet = lazy(() =>
  import("@/features/network/proxy/ProxyLayout").then((m) => ({ default: m.ProxySettingsOutlet })),
);
const ProxyOverviewPage = lazy(() =>
  import("@/features/network/proxy/ProxyPages").then((m) => ({ default: m.ProxyOverviewPage })),
);
const NetworkAlertsPage = lazy(() =>
  import("@/features/network/alerts/NetworkAlertsPage").then((m) => ({
    default: m.NetworkAlertsPage,
  })),
);
const ScopedAlertsPage = lazy(() =>
  import("@/features/network/alerts/NetworkAlertsPage").then((m) => ({
    default: m.ScopedAlertsRoute,
  })),
);
const HomeWebProtectionPage = lazy(() =>
  import("@/features/network/proxy/HomeWebProtectionPage").then((m) => ({
    default: m.HomeWebProtectionPage,
  })),
);
const ProxySignInPage = lazy(() =>
  import("@/features/network/proxy/ProxyPages").then((m) => ({ default: m.ProxySignInPage })),
);
const ProxyHistoryPage = lazy(() =>
  import("@/features/network/proxy/ProxyHistoryRoutes").then((m) => ({
    default: m.ProxyHistoryRoute,
  })),
);
const ScopedProxyHistoryRoute = lazy(() =>
  import("@/features/network/proxy/ProxyHistoryRoutes").then((m) => ({
    default: m.ScopedProxyHistoryRoute,
  })),
);
const ProxyInspectionPage = lazy(() =>
  import("@/features/network/proxy/ProxyPages").then((m) => ({ default: m.ProxyInspectionPage })),
);
const NetworkGatewaysPage = lazy(() =>
  import("@/features/network/gateways/NetworkGatewaysPage").then((m) => ({
    default: m.NetworkGatewaysPage,
  })),
);
const GatewayDetailPage = lazy(() =>
  import("@/features/network/gateways/GatewayDetailPage").then((m) => ({
    default: m.GatewayDetailPage,
  })),
);
const LegacyActivityRoute = lazy(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => ({
    default: m.LegacyActivityRoute,
  })),
);
const NetworkAuditPage = lazy(() =>
  import("@/features/network/audit/NetworkAuditPage").then((m) => ({
    default: m.NetworkAuditPage,
  })),
);
const NetworkHouseholdPage = lazy(() =>
  import("@/features/network/household/NetworkHouseholdPage").then((m) => ({
    default: m.NetworkHouseholdPage,
  })),
);
const NetworkAccessPage = lazy(() =>
  import("@/features/network/access-admin/NetworkAccessPage").then((m) => ({
    default: m.NetworkAccessPage,
  })),
);
const EnrollChooser = lazy(() =>
  import("@/features/network/enroll/EnrollChooser").then((m) => ({ default: m.EnrollChooser })),
);
const EnrollPage = lazy(() =>
  import("@/features/network/enroll/EnrollPage").then((m) => ({ default: m.EnrollPage })),
);
const DnsStatusPage = lazy(() =>
  import("@/features/network/dns-status/DnsStatusPage").then((m) => ({
    default: m.DnsStatusPage,
  })),
);
const ScopedActivityPage = lazy(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => ({
    default: m.ScopedActivityRoute,
  })),
);
const UsersPage = lazy(() =>
  import("@/features/users/UsersPage").then((m) => ({ default: m.UsersPage })),
);

/** Sets the shell's title block, then renders the page. */
function Page({ children, ...header }: PageHeader & { children: ReactNode }) {
  usePageHeader(header);
  return children;
}

function AdminOnly({ children }: { children: ReactNode }) {
  const { user } = useSession();
  return user?.role === "admin" ? children : <Navigate to="/" replace />;
}

function OperatorOnly({ children }: { children: ReactNode }) {
  const { user } = useSession();
  // Recall endpoints are operator-gated server-side; keep viewers out of the view.
  return user && user.role === "viewer" ? <Navigate to="/" replace /> : children;
}

/** Signed-in routes; all render inside the one persistent dashboard shell. */
export function AppRoutes() {
  return (
    <Routes>
      <Route element={<DashboardLayout />}>
        <Route index element={<OverviewPage />} />
        <Route
          path="/account"
          element={
            <Page
              title="Account settings"
              description="Settings for your own dashboard sign-in. These apply only to you — not to other users or the server."
            >
              <AccountSettingsPage />
            </Page>
          }
        />
        <Route
          path="/settings"
          element={
            <Page
              title="Settings"
              description="Server-wide configuration for Vantyr and every enrolled agent. Most options need an administrator."
            >
              <SettingsPage />
            </Page>
          }
        />
        <Route
          path="/logs"
          element={
            <Page
              title="Audit log"
              description="Sign-ins, operator actions and API calls on this server."
            >
              <LogsPage />
            </Page>
          }
        />
        <Route
          path="/recall"
          element={
            <OperatorOnly>
              <Page
                title="Recall"
                description="Replay screen history. Frames capture on window, URL or activity changes. Gaps mean nothing changed."
              >
                <RecallPage />
              </Page>
            </OperatorOnly>
          }
        />
        <Route path="/notifications" element={<Navigate to="/rules" replace />} />
        <Route
          path="/rules"
          element={
            <AdminOnly>
              <Page
                title="Rules"
                description="Alerts, app blocking, internet access and scheduled scripts across the fleet."
              >
                <RulesPage />
              </Page>
            </AdminOnly>
          }
        />
        <Route
          path="/groups"
          element={
            <AdminOnly>
              <Page
                title="Groups"
                description="Target many agents at once with the same rules and policies."
              >
                <GroupsPage />
              </Page>
            </AdminOnly>
          }
        />
        <Route
          path="/users"
          element={
            <Page title="People" description="">
              <UsersPage />
            </Page>
          }
        />
        <Route path="/devices/:deviceKey" element={<DeviceLayout />}>
          <Route index element={<DeviceOverviewPage />} />
          <Route path="agent" element={<AgentToolsRoute />} />
          <Route path="dns" element={<DeviceDnsPage />} />
          <Route path="proxy" element={<DeviceProxyPage />} />
        </Route>
        {/* Self-service BYOD enrollment stays outside the administrator-gated Network layout. */}
        <Route path="/network/enroll" element={<EnrollChooser />} />
        <Route path="/network/enroll/:householdId" element={<EnrollPage />} />
        {/* Events-only DNS status: also outside the administrator-gated layout. */}
        <Route path="/network/dns-status/:householdId" element={<DnsStatusPage />} />
        {/* Events-only Activity (DNS events and stats only): outside the administrator-gated layout. */}
        <Route path="/network/activity/:householdId" element={<ScopedActivityPage />} />
        <Route path="/network/alerts/:householdId" element={<ScopedAlertsPage />} />
        {/* Events-only Web requests (proxy history and counts only): outside the administrator-gated layout. */}
        <Route path="/network/proxy-requests/:householdId" element={<ScopedProxyHistoryRoute />} />
        <Route path="/network/activity" element={<LegacyActivityRoute />} />
        <Route path="/network/blocking" element={<Navigate to="/network/dns/blocking" replace />} />
        <Route path="/network/dns" element={<DnsLayout />}>
          <Route index element={<DnsQueryLogPage />} />
          <Route path="redirects" element={<DnsRedirectsPage />} />
          <Route path="blocking" element={<NetworkBlockingPage />} />
          <Route path="services" element={<DnsServicesPage />} />
          <Route path="devices" element={<DnsDevicesPage />} />
          <Route path="settings" element={<DnsSettingsPage />} />
          <Route path="status" element={<DnsStatusSubPage />} />
          <Route path="block-page" element={<DnsBlockPage />} />
          <Route path="other" element={<DnsOtherPage />} />
          {/* Earlier names of these pages. */}
          <Route path="records" element={<Navigate to="/network/dns/redirects" replace />} />
          <Route path="filters" element={<Navigate to="/network/dns/blocking" replace />} />
          <Route path="*" element={<Navigate to="/network/dns" replace />} />
        </Route>
        <Route path="/network" element={<NetworkLayout />}>
          <Route index element={<NetworkOverviewPage />} />
          <Route path="router" element={<NetworkRouterPage />} />
          <Route path="clients" element={<NetworkDevicesPage />} />
          <Route path="policies" element={<NetworkPoliciesPage />} />
          <Route path="gateways" element={<NetworkGatewaysPage />} />
          <Route path="gateways/:gatewayId" element={<GatewayDetailPage />} />
          <Route path="household" element={<NetworkHouseholdPage />} />
          <Route path="web-requests" element={<WebRequestsPage />} />
          <Route path="alerts" element={<NetworkAlertsPage />} />
          <Route path="audit" element={<NetworkAuditPage />} />
          <Route path="access" element={<NetworkAccessPage />} />
          <Route path="proxy" element={<ProxySettingsOutlet />}>
            <Route index element={<HomeWebProtectionPage />} />
            <Route path="listener" element={<ProxyOverviewPage />} />
            <Route path="sign-in" element={<ProxySignInPage />} />
            <Route path="requests" element={<ProxyHistoryPage />} />
            <Route path="inspection" element={<ProxyInspectionPage />} />
          </Route>
          <Route path="*" element={<Navigate to="/network" replace />} />
        </Route>
        <Route path="/dns/*" element={<LegacyNetworkRoute kind="dns" />} />
        <Route path="/proxy/*" element={<LegacyNetworkRoute kind="proxy" />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Route>
    </Routes>
  );
}

function LegacyNetworkRoute({ kind }: { kind: "dns" | "proxy" }) {
  const tail = useParams()["*"] ?? "";
  const location = useLocation();
  const path =
    kind === "dns" && tail === "lists"
      ? "/network/dns/blocking"
      : `/network/${kind}${tail ? `/${tail}` : ""}`;
  return <Navigate replace to={path + location.search + location.hash} />;
}
