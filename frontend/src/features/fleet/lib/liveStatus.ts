import type { AgentLiveStatus } from "@/api/types";

/**
 * Merge a partial live-status patch onto the previous snapshot. Pure helper so the merge can be
 * applied inside a functional `setState` updater — this avoids dropping bursty WebSocket events
 * that would otherwise read a stale render snapshot of `liveStatus[id]`.
 */
export function mergeLiveStatus(
  prev: AgentLiveStatus | undefined,
  patch: Partial<AgentLiveStatus>,
): AgentLiveStatus {
  return { ...(prev ?? {}), ...patch };
}

/** A device clock this far behind the server's still dates its window before the connection. */
const CLOCK_SKEW_MS = 60_000;

/**
 * Whether a stored window is what is open now. A device reports it again each time it connects, so
 * one from before that belongs to an earlier session.
 */
export function isCurrentWindow(
  reportedAt: string | null | undefined,
  connectedAt: string | null | undefined,
): boolean {
  if (!reportedAt || !connectedAt) return true;
  return !(Date.parse(reportedAt) < Date.parse(connectedAt) - CLOCK_SKEW_MS);
}
