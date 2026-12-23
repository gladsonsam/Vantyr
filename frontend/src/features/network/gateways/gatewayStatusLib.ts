import { parseReportedRevision } from "@/api/queries/network";
import type { NetworkGateway, NetworkGatewayCommand } from "@/api/types";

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

export function revisionLabel(revision: number | null | undefined): string {
  return revision === null || revision === undefined ? "None" : `Revision ${revision}`;
}

/** What the gateway sent ("r14") in the same words as everywhere else. */
export function reportedRevisionLabel(raw: string | null): string {
  if (!raw) return "None yet";
  const parsed = parseReportedRevision(raw);
  return parsed === null ? raw : `Revision ${parsed}`;
}
