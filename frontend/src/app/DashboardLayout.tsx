import { useEffect, useLayoutEffect, useMemo, useState } from "react";
import { matchPath, useLocation, useNavigate, useSearchParams } from "react-router-dom";
import { preloadPages } from "@/app/lazyPage";
import { AppShell } from "@/app/shell/AppShell";
import { PageOutlet } from "@/app/shell/PageOutlet";
import { pageCommitted } from "@/app/shell/sharedNavigation";
import { agentTabFromParam } from "@/features/agent-detail/lib/agentTabNav";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { useDeviceRows } from "@/features/devices/hooks/useDeviceRows";
import { deviceHrefForAgent } from "@/features/devices/lib/agentHref";
import { connectedCount } from "@/features/devices/lib/deviceModel";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { PageHeaderContext, type PageHeader } from "@/app/shell/usePageHeader";

/**
 * The part of an address that names a whole page here. Inside a device or a network section, the
 * nested layout keeps its header still and eases in only what changed.
 */
function pageOf(pathname: string): string {
  const [area = "", section] = pathname.split("/").filter(Boolean);
  if (area === "devices" || section === "dns") return `${area}/${section}`;
  return area;
}

/**
 * Layout route for every signed-in page: mounts the shell once so the sidebar
 * survives navigation, and renders the matched page into it.
 */
export function DashboardLayout() {
  const { navUser, logout } = useSession();
  const { agents } = useAgents();
  const network = useNetworkAccess();
  // Same rows the Devices page lists, so the badge counts every kind of device, once each.
  const { rows: deviceRows, loading: devicesLoading } = useDeviceRows();
  const onlineDevices = devicesLoading
    ? undefined
    : deviceRows.filter((row) => connectedCount(row) > 0).length;
  const location = useLocation();
  const [searchParams] = useSearchParams();
  const navigate = useNavigate();
  const [header, setHeader] = useState<PageHeader>({ title: "" });
  const agentList = useMemo(() => Object.values(agents), [agents]);

  useLayoutEffect(pageCommitted, [location]);
  useEffect(preloadPages, []);

  const onAgentPage = matchPath("/devices/:deviceKey/agent", location.pathname) !== null;

  // Browser tabs and history name the page. A page that draws its own header (a device) names itself.
  const pageTitle = header.hideTopBar ? "" : header.title;
  useEffect(() => {
    if (pageTitle) document.title = `${pageTitle} - Vantyr`;
  }, [pageTitle]);
  useEffect(
    () => () => {
      document.title = "Vantyr";
    },
    [],
  );

  return (
    <PageHeaderContext.Provider value={setHeader}>
      <AppShell
        title={header.title}
        hideTopBar={header.hideTopBar}
        currentUser={navUser}
        onLogout={() => void logout()}
        // Header user-menu action → per-user Account settings. Server settings is a
        // separate destination reached from the sidebar (/settings).
        onShowPreferences={() => navigate("/account")}
        onOpenUsers={() => navigate("/users")}
        // Network access is its own scope, so the item appears only once the server confirms it.
        showNetwork={network.state === "ready" || network.state === "setup"}
        onOpenActivityLog={() => navigate("/logs")}
        onOpenNotifications={navUser?.role === "admin" ? () => navigate("/rules") : undefined}
        agents={agentList}
        onlineDevices={onlineDevices}
        totalDevices={devicesLoading ? undefined : deviceRows.length}
        // Switching devices from an agent page keeps the open tab.
        onSelectAgent={(agentId) => {
          const tab = onAgentPage ? agentTabFromParam(searchParams.get("tab")) : "activity";
          const href = deviceHrefForAgent(agentId, deviceRows, { search: `?tab=${tab}` });
          if (href) navigate(href);
        }}
      >
        <PageOutlet page={pageOf(location.pathname)} className="flex flex-col gap-8" />
      </AppShell>
    </PageHeaderContext.Provider>
  );
}
