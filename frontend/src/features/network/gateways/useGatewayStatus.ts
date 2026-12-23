import { useQuery } from "@tanstack/react-query";
import { dnsQueries, useDnsReporters } from "@/api/queries/dnsManagement";
import { networkQueries, type GatewayStatus } from "@/api/queries/network";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { useNow } from "@/features/network/lib/useNow";
import {
  dnsGatewayViews,
  gatewayStatus,
  overallState,
  type GatewayStatusView,
} from "./gatewayStatus";

/** The household's DNS gateways and how each is doing, kept up to date while shown. */
export function useDnsGateways(householdId: string, refetchInterval = 15_000) {
  const isAdmin = useNetworkAdmin(householdId);
  const status = useQuery({ ...dnsQueries.status(householdId), refetchInterval });
  const reporters = useDnsReporters(householdId);
  const inventory = useQuery({
    ...networkQueries.gateways(householdId),
    enabled: isAdmin,
    refetchInterval: 60_000,
  });
  const gateways = status.data
    ? dnsGatewayViews(
        status.data,
        inventory.data?.gateways ?? [],
        reporters.data?.reporters ?? [],
        status.dataUpdatedAt,
      )
    : undefined;
  return { status, gateways };
}

/** Saving is not the same as working: this follows whether a gateway has picked the settings up. */
export function useGatewayProgress(householdId: string) {
  const { status, gateways } = useDnsGateways(householdId, 5000);
  return { status, state: gateways && overallState(gateways) };
}

/**
 * How one gateway of the list is doing, with what a DNS gateway reported mixed in. `null` while that
 * report is still loading, so nothing wrong flashes by.
 */
export function useGatewayView(
  householdId: string,
): (row: GatewayStatus) => GatewayStatusView | null {
  const clock = useNow();
  const status = useQuery({ ...dnsQueries.status(householdId), refetchInterval: 15_000 });
  const reporters = useDnsReporters(householdId);
  return ({ gateway, observation, desired }) => {
    if (gateway.kind === "dns" && status.isPending) return null;
    const reported = status.data?.gateways.find((row) => row.gateway_id === gateway.id);
    return gatewayStatus(
      {
        gateway,
        observation,
        desired,
        reporter: reporters.data?.reporters.find((row) => row.gateway_id === gateway.id),
        ...(gateway.kind === "dns" && status.data
          ? { dns: { status: reported?.status ?? null, saved: status.data.desired_version } }
          : {}),
      },
      Math.max(status.dataUpdatedAt, clock),
    );
  };
}
