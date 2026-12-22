import { useLocation, useSearchParams } from "react-router-dom";
import { Globe, LayoutDashboard, Waypoints, type LucideIcon } from "lucide-react";
import {
  AGENT_NAV_GROUPS,
  AGENT_TAB_META,
  agentNavLabel,
  agentNavTab,
  agentTabFromParam,
} from "@/features/agent-detail/lib/agentTabNav";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";
import { hasAgentTools } from "@/features/devices/lib/findDeviceRow";

interface NavItem {
  id: string;
  label: string;
  icon: LucideIcon;
  to: string;
}

interface NavGroup {
  label: string | null;
  items: NavItem[];
}

/** What this device has, and nothing it does not: a phone on DNS only gets Overview and DNS. */
export function deviceNav(row: DeviceRow): NavGroup[] {
  const base = `/devices/${row.key}`;
  const overview: NavItem = { id: "overview", label: "Overview", icon: LayoutDashboard, to: base };
  const network: NavItem[] = [
    ...(row.connections.dns.state !== "none"
      ? [{ id: "dns", label: "DNS", icon: Globe, to: `${base}/dns` }]
      : []),
    ...(row.connections.proxy.state !== "none"
      ? [{ id: "proxy", label: "Proxy", icon: Waypoints, to: `${base}/proxy` }]
      : []),
  ];
  if (!hasAgentTools(row)) return [{ label: null, items: [overview, ...network] }];
  const [first, control, system] = AGENT_NAV_GROUPS.map((group) => ({
    label: group.label,
    items: group.tabs.map((tab) => ({
      id: tab as string,
      label: agentNavLabel(tab),
      icon: AGENT_TAB_META[tab].icon,
      to: `${base}/agent?tab=${tab}`,
    })),
  }));
  return [
    { ...first!, items: [overview, ...first!.items] },
    control!,
    ...(network.length ? [{ label: "Network", items: network }] : []),
    system!,
  ];
}

/** The open entry's id for the current address. */
export function useOpenItem(row: DeviceRow): string {
  const { pathname } = useLocation();
  const [params] = useSearchParams();
  const section = pathname.slice(`/devices/${row.key}`.length).replace(/^\//, "").split("/")[0];
  if (section === "agent") return agentNavTab(agentTabFromParam(params.get("tab")));
  return section || "overview";
}

/** The name of the open page, for the phone's menu button. */
export function useOpenDevicePage(row: DeviceRow): string {
  const open = useOpenItem(row);
  return (
    deviceNav(row)
      .flatMap((group) => group.items)
      .find((item) => item.id === open)?.label ?? "Overview"
  );
}
