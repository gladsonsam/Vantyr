import { Link, useNavigate } from "react-router-dom";
import { ArrowLeft } from "lucide-react";
import {
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
} from "@vantyr/ui/components/sidebar";
import { onPlainClick } from "@/app/shell/sharedNavigation";
import { closeDevice } from "@/features/devices/lib/deviceTransition";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";
import { deviceNav, useOpenItem } from "@/features/devices/lib/deviceNav";

/**
 * Inside a device the app's sidebar becomes that device's menu, so there is one menu on screen, not
 * a sidebar, a tab bar and a second row of tabs. "All devices" goes back to the app's own menu.
 */
export function DeviceSidebarNav({ row }: { row: DeviceRow }) {
  const open = useOpenItem(row);
  const navigate = useNavigate();
  return (
    <>
      <SidebarGroup className="pb-0">
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton
              tooltip="All devices"
              className="text-sidebar-foreground/70"
              render={
                <Link to="/" onClick={onPlainClick(() => closeDevice(row, () => navigate("/")))} />
              }
            >
              <ArrowLeft />
              <span>All devices</span>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarGroup>
      <nav aria-label={`${row.label} tools`} className="contents">
        {deviceNav(row).map((group) => (
          <SidebarGroup key={group.label ?? "main"} className="py-1">
            {group.label ? (
              <SidebarGroupLabel className="h-6">{group.label}</SidebarGroupLabel>
            ) : null}
            <SidebarGroupContent>
              <SidebarMenu>
                {group.items.map((item) => (
                  <SidebarMenuItem key={item.id}>
                    <SidebarMenuButton
                      isActive={item.id === open}
                      tooltip={item.label}
                      className="h-8"
                      render={
                        <Link to={item.to} aria-current={item.id === open ? "page" : undefined} />
                      }
                    >
                      <item.icon />
                      <span>{item.label}</span>
                    </SidebarMenuButton>
                  </SidebarMenuItem>
                ))}
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        ))}
      </nav>
    </>
  );
}
