import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { DnsManagementScope } from "@/features/network/dns/DnsManagementScope";
import { HouseholdRuntime } from "@/features/network/runtime/HouseholdRuntime";
import { DnsLogView } from "./DnsLogView";

/**
 * The DNS log for any page: the whole home, or one device when `deviceId` (a household device id) is
 * given. It finds the household and the DNS settings by itself, and shows nothing to people without
 * access to the network.
 */
export function DnsLog({ deviceId }: { deviceId?: string }) {
  const access = useNetworkAccess();
  if (access.state !== "ready") return null;
  const household = access.household.id;
  return (
    <HouseholdRuntime householdId={household}>
      <DnsManagementScope householdId={household} optional quiet>
        {/* Another device is another log: its search and open rows must not carry over. */}
        <DnsLogView key={deviceId} deviceId={deviceId} />
      </DnsManagementScope>
    </HouseholdRuntime>
  );
}
