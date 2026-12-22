import { parseReportedRevision, type GatewayStatus } from "@/api/queries/network";
import type { NetworkGateway, NetworkGatewayCommand } from "@/api/types";

/** A gateway is "online" when its newest report is recent; it is a report, not a connection check. */
const ONLINE_WINDOW_MS = 5 * 60_000;

export const GATEWAY_KIND_LABEL: Record<NetworkGateway["kind"], string> = {
  dns: "DNS",
  proxy: "Web proxy",
};

export const COMMAND_LABEL: Record<NetworkGatewayCommand, string> = {
  heartbeat: "Check in",
  read_policy: "Get policies",
  read_dns_management: "Get DNS settings",
  report_dns_status: "Report DNS status",
  report_dns_events: "Send the DNS query log",
  introspect_proxy: "Check proxy sign-ins",
  report_proxy_events: "Send web requests",
  renew_worker_credential: "Renew its own token",
};

export function commandNames(commands: readonly string[]): string {
  return commands
    .map((command) => COMMAND_LABEL[command as NetworkGatewayCommand] ?? command)
    .join(", ");
}

export interface GatewayState {
  label: string;
  /** Text colour class. */
  tone: string;
  /** What the gateway said went wrong. */
  problem?: string;
}

const OK = "text-success";
const WAITING = "text-warning";
const QUIET = "text-muted-foreground";
const BAD = "text-destructive";

/** The one state that matters most right now, worst first. "Up to date" is what the gateway reported. */
export function gatewayState({ gateway, observation, desired }: GatewayStatus): GatewayState {
  if (gateway.revoked_at) return { label: "Revoked", tone: BAD };
  if (!gateway.enabled) return { label: "Turned off", tone: QUIET };
  if (!gateway.last_seen_at) return { label: "Never connected", tone: QUIET };
  const seen = new Date(gateway.last_seen_at).getTime();
  if (Number.isNaN(seen) || Date.now() - seen > ONLINE_WINDOW_MS)
    return { label: "Not reporting", tone: WAITING };
  if (observation?.reportedFailure)
    return { label: "Failing", tone: BAD, problem: observation.reportedFailure };
  if (!desired) return { label: "Online", tone: OK };
  if (parseReportedRevision(observation?.reportedAppliedRevision ?? null) === desired.revision)
    return { label: "Up to date", tone: OK };
  const cannotRead = observation && !observation.reportedCapabilities.includes("config-read");
  return {
    label: "Updating",
    tone: WAITING,
    problem: cannotRead ? "It isn’t reading policies. Check what its token allows." : undefined,
  };
}

export function revisionLabel(revision: number | null | undefined): string {
  return revision === null || revision === undefined ? "None" : `Revision ${revision}`;
}

/** What the gateway sent ("r14") in the same words as everywhere else. */
export function reportedRevisionLabel(raw: string | null): string {
  if (!raw) return "None yet";
  const parsed = parseReportedRevision(raw);
  return parsed === null ? raw : `Revision ${parsed}`;
}
