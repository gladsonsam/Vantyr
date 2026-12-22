import { useQuery } from "@tanstack/react-query";
import { api } from "@/api";
import { dnsKeys } from "@/api/queries/dnsManagement";
import type { DnsGatewayStatus, DnsReporter, DnsStatusView } from "@/api/types";

/** A gateway reports every few seconds, so two minutes of silence means something is wrong. */
const REPORT_MAX_AGE_MS = 120_000;

export type GatewayState =
  | "current"
  | "updating"
  /** It refused the latest settings. */
  | "failed"
  /** It answers lookups, but nothing says it reads its settings. */
  | "detached"
  | "silent";

export const GATEWAY_STATE: Record<GatewayState, { label: string; text: string }> = {
  current: { label: "Up to date", text: "text-success" },
  updating: { label: "Updating", text: "text-info" },
  failed: { label: "Couldn’t apply changes", text: "text-destructive" },
  detached: { label: "Not picking up changes", text: "text-warning" },
  silent: { label: "Not reporting", text: "text-warning" },
};

/** What one gateway last said about itself, against the settings that are saved. */
export function gatewayState(
  gateway: DnsGatewayStatus,
  saved: number | null,
  now: number,
  reporter?: DnsReporter,
): GatewayState {
  const { status } = gateway;
  if (status?.applied?.last_error) return "failed";
  if (status && now - Date.parse(status.received_at) < REPORT_MAX_AGE_MS)
    return (status.applied?.config_version ?? 0) >= (saved ?? 0) ? "current" : "updating";
  if (reporter?.report_present && !reporter.stale) return saved === null ? "current" : "detached";
  return "silent";
}

/** The household's DNS as a whole: one gateway in use is enough for the settings to work. */
function overallState(view: DnsStatusView, saved: number, now: number): GatewayState | "none" {
  const states = new Set(view.gateways.map((gateway) => gatewayState(gateway, saved, now)));
  if (states.size === 0) return "none";
  const order: GatewayState[] = ["current", "failed", "updating"];
  return order.find((state) => states.has(state)) ?? "silent";
}

/** Saving is not the same as working: this follows whether a gateway has picked `version` up. */
export function useGatewayProgress(householdId: string, version: number) {
  const status = useQuery({
    queryKey: dnsKeys.status(householdId),
    queryFn: () => api.dnsStatus(householdId),
    refetchInterval: 5000,
  });
  return {
    status,
    state: status.data ? overallState(status.data, version, status.dataUpdatedAt) : undefined,
  };
}
