import { useSyncExternalStore } from "react";
import { api, errorText } from "@/api";
import type { OsKind } from "@/components/common/OsBadge";
import { isNewerVersion, normalizeVersion } from "@/features/fleet/lib/fleetUtils";

/** An update someone asked for; `from` is the version the device reported at that moment. */
export interface UpdateRequest {
  at: number;
  from: string;
  /** Set when the server could not pass the request on. */
  error?: string;
}

/**
 * - `available`: a newer version exists and can be installed from here now.
 * - `offline`: a newer version exists, but the device has to be on to install it.
 * - `manual`: this kind of agent cannot update itself.
 * - `updating`: asked for, and the device has not reported the new version yet.
 * - `failed`: asked for, and it did not happen.
 */
export type AgentUpdateState = "none" | "available" | "offline" | "manual" | "updating" | "failed";

/** Download, install and reconnect normally take a minute or two. */
export const UPDATE_TIMEOUT_MS = 5 * 60_000;

/**
 * The agent never reports a failed install, and the server's OK only means the request was sent. The
 * one proof is the device reporting another version, so an update that takes too long has failed.
 */
export function agentUpdateState({
  version,
  latest,
  online,
  os,
  request,
  now,
}: {
  version: string | null | undefined;
  latest: string | null | undefined;
  online: boolean;
  os: OsKind;
  request: UpdateRequest | undefined;
  now: number;
}): AgentUpdateState {
  if (!isNewerVersion(latest, version)) return "none";
  // Only the Windows agent can install a new version when asked to.
  if (os !== "windows" && os !== "unknown") return "manual";
  const current = request?.from === normalizeVersion(version) ? request : undefined;
  if (current && !current.error && now - current.at < UPDATE_TIMEOUT_MS) return "updating";
  if (!online) return "offline";
  return current ? "failed" : "available";
}

let requests: Readonly<Record<string, UpdateRequest>> = {};
const listeners = new Set<() => void>();

function record(agentId: string, request: UpdateRequest) {
  requests = { ...requests, [agentId]: request };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Requests sent from this browser tab, shared by every page that shows an agent's version. */
export function useAgentUpdateRequests() {
  return useSyncExternalStore(subscribe, () => requests);
}

export async function requestAgentUpdate(agentId: string, version: string | null | undefined) {
  const request = { at: Date.now(), from: normalizeVersion(version) };
  record(agentId, request);
  try {
    await api.agentUpdateNow(agentId);
  } catch (error) {
    record(agentId, { ...request, error: errorText(error) });
  }
}
