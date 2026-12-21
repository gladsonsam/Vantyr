import {
  Activity,
  FileCode,
  FolderOpen,
  Lock,
  MonitorPlay,
  Package,
  Power,
  RotateCcw,
  Settings,
  ShieldBan,
  SquareTerminal,
  Zap,
  type LucideIcon,
} from "lucide-react";
import type { TabKey } from "./agentTabNav";

/** Canonical icon and label for an action, shared by the fleet menu, cards and device page. */
export interface AgentActionMeta {
  label: string;
  icon: LucideIcon;
}

export type AgentPowerActionKey = "wake" | "lock" | "restart" | "shutdown";

/** Power actions; `…` marks the ones that ask for confirmation first. */
export const AGENT_POWER_ACTION_META: Record<AgentPowerActionKey, AgentActionMeta> = {
  wake: { label: "Wake on LAN", icon: Zap },
  lock: { label: "Lock screen", icon: Lock },
  restart: { label: "Restart…", icon: RotateCcw },
  shutdown: { label: "Shut down…", icon: Power },
};

/** The tools a device row can jump straight into. */
export type AgentQuickToolKey = Extract<
  TabKey,
  "live" | "activity" | "terminal" | "files" | "control" | "scripts" | "software" | "settings"
>;

export const AGENT_QUICK_TOOL_META: Record<AgentQuickToolKey, AgentActionMeta> = {
  live: { label: "Live screen", icon: MonitorPlay },
  activity: { label: "Activity timeline", icon: Activity },
  terminal: { label: "Terminal", icon: SquareTerminal },
  files: { label: "Files", icon: FolderOpen },
  control: { label: "Blocking", icon: ShieldBan },
  scripts: { label: "Run scripts", icon: FileCode },
  software: { label: "Software", icon: Package },
  settings: { label: "Settings", icon: Settings },
};
