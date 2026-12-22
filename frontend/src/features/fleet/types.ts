import type { Agent, AgentLiveStatus } from "@/api/types";
import type { OsKind } from "@/components/common/OsBadge";
import type { AgentUpdateState } from "@/features/agent-update/agentUpdates";

/** Connectivity/activity states for a fleet row. */
export type FleetStatus = "connected" | "ok" | "active" | "afk" | "offline" | "blocked" | "danger";

export interface FleetRow extends Agent {
  appBlockEnabledCount: number | null;
  appBlockExamples: string[] | null;
  enrichmentStatus?: "ready" | "loading" | "missing" | "error";
  infoReportedAt?: string | null;
  windowReportedAt?: string | null;
  displayName: string;
  effectiveUptimeSecs?: number;
  idleSecs?: number;
  internetBlocked: boolean | null;
  internetBlockedSource: string | null;
  ip: string;
  lastWindow: string;
  liveStatus?: AgentLiveStatus;
  os: OsKind;
  status: FleetStatus;
  statusLabel: string;
  user: string;
  version: string | null;
  update: AgentUpdateState;
  /** Why the server could not pass on the last update request. */
  updateError?: string;
}
