import type { ReactNode } from "react";
import { Navigate, Route, Routes, useLocation, useParams } from "react-router-dom";
import { DashboardLayout } from "./DashboardLayout";
import { lazyPage } from "./lazyPage";
import { useSession } from "@/app/providers/useSession";
import { usePageHeader, type PageHeader } from "@/app/shell/usePageHeader";

// Fetched ahead of time in this order, so what is opened most comes first.
const OverviewPage = lazyPage(() =>
  import("@/features/fleet/OverviewPage").then((m) => m.OverviewPage),
);
const DeviceLayout = lazyPage(() =>
  import("@/features/devices/DeviceLayout").then((m) => m.DeviceLayout),
);
const DeviceOverviewPage = lazyPage(() =>
  import("@/features/devices/pages/DeviceOverviewPage").then((m) => m.DeviceOverviewPage),
);
const AgentToolsRoute = lazyPage(() =>
  import("@/features/agent-detail/AgentToolsRoute").then((m) => m.AgentToolsRoute),
);
const DeviceDnsPage = lazyPage(() =>
  import("@/features/devices/pages/DeviceDnsPage").then((m) => m.DeviceDnsPage),
);
const DnsLayout = lazyPage(() =>
  import("@/features/network/dns/DnsLayout").then((m) => m.DnsLayout),
);
const DnsQueryLogPage = lazyPage(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => m.DnsQueryLogPage),
);
const AccountSettingsPage = lazyPage(() =>
  import("@/features/settings/AccountSettingsPage").then((m) => m.AccountSettingsPage),
);
const SettingsPage = lazyPage(() =>
  import("@/features/settings/SettingsPage").then((m) => m.SettingsPage),
);
const LogsPage = lazyPage(() => import("@/features/logs/LogsPage").then((m) => m.LogsPage));
const RecallPage = lazyPage(() => import("@/features/recall/RecallPage").then((m) => m.RecallPage));
const RulesPage = lazyPage(() => import("@/features/rules/RulesPage").then((m) => m.RulesPage));
const GroupsPage = lazyPage(() => import("@/features/groups/GroupsPage").then((m) => m.GroupsPage));
const DeviceProxyPage = lazyPage(() =>
  import("@/features/devices/pages/DeviceProxyPage").then((m) => m.DeviceProxyPage),
);
const NetworkLayout = lazyPage(() =>
  import("@/features/network/NetworkLayout").then((m) => m.NetworkLayout),
);
const NetworkOverviewPage = lazyPage(() =>
  import("@/features/network/overview/NetworkOverviewPage").then((m) => m.NetworkOverviewPage),
);
const NetworkDevicesPage = lazyPage(() =>
  import("@/features/network/router/NetworkDevicesPage").then((m) => m.NetworkDevicesPage),
);
const NetworkRouterPage = lazyPage(() =>
  import("@/features/network/router/NetworkRouterPage").then((m) => m.NetworkRouterPage),
);
const NetworkPoliciesPage = lazyPage(() =>
  import("@/features/network/policies/NetworkPoliciesPage").then((m) => m.NetworkPoliciesPage),
);
const WebRequestsPage = lazyPage(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => m.WebRequestsPage),
);
const NetworkBlockingPage = lazyPage(() =>
  import("@/features/network/blocking/NetworkBlockingPage").then((m) => m.NetworkBlockingPage),
);
const DnsStatusSubPage = lazyPage(() =>
  import("@/features/network/dns/DnsPages").then((m) => m.DnsStatusPage),
);
const DnsServicesPage = lazyPage(() =>
  import("@/features/network/dns/DnsPages").then((m) => m.DnsServicesPage),
);
const DnsSettingsPage = lazyPage(() =>
  import("@/features/network/dns/DnsPages").then((m) => m.DnsSettingsPage),
);
const DnsRedirectsPage = lazyPage(() =>
  import("@/features/network/dns/DnsRedirectsPage").then((m) => m.DnsRedirectsPage),
);
const DnsDevicesPage = lazyPage(() =>
  import("@/features/network/dns/DnsPages").then((m) => m.DnsDevicesPage),
);
const DnsBlockPage = lazyPage(() =>
  import("@/features/network/dns/DnsPages").then((m) => m.DnsBlockPage),
);
const DnsOtherPage = lazyPage(() =>
  import("@/features/network/dns/DnsOtherPage").then((m) => m.DnsOtherPage),
);
const ProxySettingsOutlet = lazyPage(() =>
  import("@/features/network/proxy/ProxyLayout").then((m) => m.ProxySettingsOutlet),
);
const ProxyOverviewPage = lazyPage(() =>
  import("@/features/network/proxy/ProxyPages").then((m) => m.ProxyOverviewPage),
);
const NetworkAlertsPage = lazyPage(() =>
  import("@/features/network/alerts/NetworkAlertsPage").then((m) => m.NetworkAlertsPage),
);
const ScopedAlertsPage = lazyPage(() =>
  import("@/features/network/alerts/NetworkAlertsPage").then((m) => m.ScopedAlertsRoute),
);
const HomeWebProtectionPage = lazyPage(() =>
  import("@/features/network/proxy/HomeWebProtectionPage").then((m) => m.HomeWebProtectionPage),
);
const ProxySignInPage = lazyPage(() =>
  import("@/features/network/proxy/ProxyPages").then((m) => m.ProxySignInPage),
);
const ProxyHistoryPage = lazyPage(() =>
  import("@/features/network/proxy/ProxyHistoryRoutes").then((m) => m.ProxyHistoryRoute),
);
const ScopedProxyHistoryRoute = lazyPage(() =>
  import("@/features/network/proxy/ProxyHistoryRoutes").then((m) => m.ScopedProxyHistoryRoute),
);
const ProxyInspectionPage = lazyPage(() =>
  import("@/features/network/proxy/ProxyPages").then((m) => m.ProxyInspectionPage),
);
const NetworkGatewaysPage = lazyPage(() =>
  import("@/features/network/gateways/NetworkGatewaysPage").then((m) => m.NetworkGatewaysPage),
);
const GatewayDetailPage = lazyPage(() =>
  import("@/features/network/gateways/GatewayDetailPage").then((m) => m.GatewayDetailPage),
);
const LegacyActivityRoute = lazyPage(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => m.LegacyActivityRoute),
);
const NetworkAuditPage = lazyPage(() =>
  import("@/features/network/audit/NetworkAuditPage").then((m) => m.NetworkAuditPage),
);
const NetworkHouseholdPage = lazyPage(() =>
  import("@/features/network/household/NetworkHouseholdPage").then((m) => m.NetworkHouseholdPage),
);
const NetworkAccessPage = lazyPage(() =>
  import("@/features/network/access-admin/NetworkAccessPage").then((m) => m.NetworkAccessPage),
);
const EnrollChooser = lazyPage(() =>
  import("@/features/network/enroll/EnrollChooser").then((m) => m.EnrollChooser),
);
const EnrollPage = lazyPage(() =>
  import("@/features/network/enroll/EnrollPage").then((m) => m.EnrollPage),
);
const DnsStatusPage = lazyPage(() =>
  import("@/features/network/dns-status/DnsStatusPage").then((m) => m.DnsStatusPage),
);
const ScopedActivityPage = lazyPage(() =>
  import("@/features/network/activity/NetworkActivityPage").then((m) => m.ScopedActivityRoute),
);
const UsersPage = lazyPage(() => import("@/features/users/UsersPage").then((m) => m.UsersPage));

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
            <Page title="Account settings">
              <AccountSettingsPage />
            </Page>
          }
        />
        <Route
          path="/settings"
          element={
            <Page title="Settings">
              <SettingsPage />
            </Page>
          }
        />
        <Route
          path="/logs"
          element={
            <Page title="Audit log">
              <LogsPage />
            </Page>
          }
        />
        <Route
          path="/recall"
          element={
            <OperatorOnly>
              <Page title="Recall">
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
              <Page title="Rules">
                <RulesPage />
              </Page>
            </AdminOnly>
          }
        />
        <Route
          path="/groups"
          element={
            <AdminOnly>
              <Page title="Groups">
                <GroupsPage />
              </Page>
            </AdminOnly>
          }
        />
        <Route
          path="/users"
          element={
            <Page title="People">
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
        {/* Alert links sent before devices had their own pages. */}
        <Route path="/agents/:agentId" element={<LegacyAgentRoute />} />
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

function LegacyAgentRoute() {
  const { agentId = "" } = useParams();
  const { search, hash } = useLocation();
  return <Navigate replace to={`/devices/agent:${agentId}/agent${search}${hash}`} />;
}
