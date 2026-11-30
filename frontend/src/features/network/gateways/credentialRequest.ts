import type { NetworkGatewayCommand, NetworkGatewayKind } from "@/api/types";

export interface CredentialRequestValues {
  hours: string;
  /** Keep explicitly granted service permissions when rotating an existing token. */
  preservedCommands?: NetworkGatewayCommand[];
  readPolicy: boolean;
  /** DNS gateways only. */
  readDnsManagement: boolean;
  /** DNS gateways only. */
  reportDnsStatus: boolean;
  /** DNS gateways only. */
  reportDnsEvents: boolean;
}

export const DEFAULT_CREDENTIAL_REQUEST: CredentialRequestValues = {
  hours: "24",
  readPolicy: true,
  readDnsManagement: false,
  reportDnsStatus: false,
  reportDnsEvents: false,
};

/** Pre-checks the scopes a previous credential held. Never upgrades: only what it had. */
export function valuesFromCommands(
  commands: readonly NetworkGatewayCommand[],
): CredentialRequestValues {
  return {
    hours: "24",
    preservedCommands: commands.filter((command) =>
      ["introspect_proxy", "report_proxy_events", "renew_worker_credential"].includes(command),
    ),
    readPolicy: commands.includes("read_policy"),
    readDnsManagement: commands.includes("read_dns_management"),
    reportDnsStatus: commands.includes("report_dns_status"),
    reportDnsEvents: commands.includes("report_dns_events"),
  };
}

/** Heartbeat is always sent; the DNS scopes are only ever requested for DNS gateways. */
export function toCredentialBody(
  values: CredentialRequestValues,
  kind: NetworkGatewayKind = "dns",
) {
  const hours = Math.min(720, Math.max(1, Math.round(Number(values.hours)) || 24));
  const commands: NetworkGatewayCommand[] = ["heartbeat"];
  if (values.readPolicy) commands.push("read_policy");
  if (kind === "dns") {
    if (values.readDnsManagement) commands.push("read_dns_management");
    if (values.reportDnsStatus) commands.push("report_dns_status");
    if (values.reportDnsEvents) commands.push("report_dns_events");
  }
  for (const command of values.preservedCommands ?? []) {
    if (
      command === "renew_worker_credential" ||
      (kind === "proxy" && ["introspect_proxy", "report_proxy_events"].includes(command))
    )
      commands.push(command);
  }
  return { expires_in_hours: hours, commands: [...new Set(commands)] };
}
