import type { Agent, AgentInfo, AgentLiveStatus } from "@/api/types";
import type { OsKind } from "@/components/common/OsBadge";

export type AgentAction =
  "restart-host" | "shutdown-host" | "lock-host" | "request-info" | "wake-lan";
export type AgentStatus = "connected" | "active" | "afk" | "offline";

export function formatUptime(secs?: number | null) {
  if (secs == null || secs < 0) return "-";
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  if (days > 0) return `${days}d ${hours}h ${mins}m`;
  if (hours > 0) return `${hours}h ${mins}m`;
  return `${mins}m`;
}

export function formatLastSeen(timestamp: string | null | undefined) {
  if (!timestamp) return "Never";
  const parsed = new Date(timestamp).getTime();
  if (Number.isNaN(parsed)) return "Unknown";
  const diffSec = Math.max(0, Math.floor((Date.now() - parsed) / 1000));
  const mins = Math.floor(diffSec / 60);
  const hours = Math.floor(mins / 60);
  const days = Math.floor(hours / 24);
  if (days > 0) return `${days}d ago`;
  if (hours > 0) return `${hours}h ago`;
  if (mins > 0) return `${mins}m ago`;
  return `${diffSec}s ago`;
}

export function osFromInfo(info: AgentInfo | null | undefined): OsKind {
  const os = `${info?.os_name ?? ""} ${info?.kernel_version ?? ""}`.toLowerCase();
  if (os.includes("windows")) return "windows";
  if (os.includes("darwin") || os.includes("mac")) return "macos";
  if (os.includes("docker")) return "docker";
  if (
    /linux|ubuntu|debian|fedora|cent\s?os|red\s?hat|rhel|arch|alpine|suse|mint|rocky|alma|gentoo|kali|manjaro|raspbian/.test(
      os,
    )
  )
    return "linux";
  return "unknown";
}

export function statusFor(
  agent: Agent,
  liveStatus?: AgentLiveStatus,
): { status: AgentStatus; label: string } {
  if (!agent.online) return { status: "offline", label: "Offline" };
  if (liveStatus?.activity === "afk") return { status: "afk", label: "AFK" };
  if (liveStatus?.activity === "active") return { status: "active", label: "Active now" };
  return { status: "connected", label: "Online" };
}

/** Status is carried by the hue of the status word alone: no pill, no dot. */
export function statusHue(status: AgentStatus): string {
  if (status === "afk") return "text-warning";
  if (status === "offline") return "text-muted-foreground";
  return "text-success";
}

/** Uptime as of now: the reported figure plus the time since the report. */
export function liveUptimeSecs(info: AgentInfo | null, nowMs: number): number | null {
  if (info?.uptime_secs == null) return null;
  if (typeof info.ts !== "number" || !Number.isFinite(info.ts)) return info.uptime_secs;
  return info.uptime_secs + Math.max(0, Math.floor((nowMs - info.ts * 1000) / 1000));
}

/** Uptime in its largest useful unit, for a line of facts ("Up 3 days"). */
export function uptimePhrase(secs: number): string {
  const days = Math.floor(secs / 86400);
  const hours = Math.floor(secs / 3600);
  const mins = Math.floor(secs / 60);
  const [n, unit] = days > 0 ? [days, "day"] : hours > 0 ? [hours, "hour"] : [mins, "minute"];
  return `Up ${n} ${unit}${n === 1 ? "" : "s"}`;
}

/** Prefer the current info report, then inventory's recorded version. */
export function agentVersion(info: AgentInfo | null, agent: Agent): string {
  return info?.agent_version ?? agent.agent_version ?? "-";
}
