import { NavLink, Outlet } from "react-router-dom";
import { Globe, Radio, ScanEye, Smartphone, UserRound } from "lucide-react";
import { SettingsNavLinks } from "@/features/settings/components/SettingsLayout";
import { NetworkArea } from "@/features/network/NetworkLayout";

const SECTIONS = [
  { id: "overview", to: "/proxy", label: "Devices", icon: Smartphone },
  { id: "listener", to: "/proxy/listener", label: "Listener", icon: Radio },
  { id: "sign-in", to: "/proxy/sign-in", label: "Sign-in", icon: UserRound },
  { id: "requests", to: "/proxy/requests", label: "Web requests", icon: Globe },
  { id: "inspection", to: "/proxy/inspection", label: "HTTPS inspection", icon: ScanEye },
] as const;

/** Proxy has its own place in the sidebar, with its credentials, sessions and inspection as sub-pages. */
export function ProxyLayout() {
  return (
    <NetworkArea
      title="Proxy"
      description="The Vantyr proxy: where it listens, who signs in through it, and whether HTTPS inspection is on."
      nav={<SettingsNavLinks items={SECTIONS} label="Proxy sections" />}
    />
  );
}

export function ProxySettingsOutlet() {
  return (
    <div className="space-y-6">
      <nav
        aria-label="Web protection"
        className="flex flex-wrap gap-x-5 gap-y-2 border-b border-border pb-3 text-sm"
      >
        {SECTIONS.map((item) => (
          <NavLink
            key={item.id}
            end
            to={item.to.replace("/proxy", "/network/proxy")}
            className={({ isActive }) =>
              isActive
                ? "font-medium text-foreground"
                : "text-muted-foreground hover:text-foreground"
            }
          >
            {item.label}
          </NavLink>
        ))}
      </nav>
      <Outlet />
    </div>
  );
}
