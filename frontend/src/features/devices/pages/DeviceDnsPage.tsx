import { AgentDnsActivity } from "../components/RouterDeviceActivity";
import { ConnectionFacts } from "@/features/devices/components/ConnectionFacts";
import { DeviceRules } from "@/features/devices/components/DeviceRules";
import { QueriesCard } from "@/features/devices/components/dns/QueriesCard";
import { QueryLog } from "@/features/devices/components/dns/QueryLog";
import { RunCheck } from "@/features/devices/components/RunCheck";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { DnsManagementScope } from "@/features/network/dns/DnsManagementScope";
import { useDevice } from "@/features/devices/deviceContext";

/** This device as Vantyr DNS sees it: the log first, then how much it asks and the rules behind it. */
export function DeviceDnsPage() {
  const device = useDevice();
  const access = useNetworkAccess();
  const dns = device.connections.dns;
  return (
    <div className="space-y-6">
      <ConnectionFacts title="Vantyr DNS" connection={dns} seenLabel="Last query" compact>
        {device.deviceId ? (
          <RunCheck deviceId={device.deviceId} kind="dns" deviceLabel={device.label} compact />
        ) : null}
      </ConnectionFacts>
      {device.agentNetwork?.length ? <AgentDnsActivity /> : null}
      {device.deviceId && !device.agentNetwork?.length ? (
        <>
          {access.state === "ready" ? (
            <DnsManagementScope householdId={access.household.id} optional quiet>
              <QueryLog deviceId={device.deviceId} />
            </DnsManagementScope>
          ) : (
            <QueryLog deviceId={device.deviceId} />
          )}
          <QueriesCard deviceId={device.deviceId} />
        </>
      ) : null}
      {device.deviceId ? <DeviceRules deviceId={device.deviceId} /> : null}
    </div>
  );
}
