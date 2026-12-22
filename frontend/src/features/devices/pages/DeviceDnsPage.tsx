import { ConnectionNotice } from "@/features/devices/components/ConnectionNotice";
import { DeviceRules } from "@/features/devices/components/DeviceRules";
import { DnsRequestsCard } from "@/features/devices/components/DnsRequestsCard";
import { QueriesCard } from "@/features/devices/components/dns/QueriesCard";
import { QueryLog } from "@/features/devices/components/dns/QueryLog";
import { RunCheck } from "@/features/devices/components/RunCheck";
import { useDevice } from "@/features/devices/deviceContext";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { DnsManagementScope } from "@/features/network/dns/DnsManagementScope";

/** This device as Vantyr DNS sees it: how much it asks, the log, and the rules behind it. */
export function DeviceDnsPage() {
  const device = useDevice();
  const { deviceId } = device;
  const byAddress = Boolean(device.agentNetwork?.length);
  return (
    <div className="space-y-6">
      <ConnectionNotice
        connection={device.connections.dns}
        title="DNS stopped hearing from this device"
      />
      {byAddress ? <DnsRequestsCard by="agent" /> : null}
      {deviceId && !byAddress ? (
        <>
          <QueriesCard deviceId={deviceId} action={<RunCheck deviceId={deviceId} kind="dns" />} />
          <DeviceQueryLog deviceId={deviceId} />
        </>
      ) : null}
      {deviceId ? <DeviceRules deviceId={deviceId} /> : null}
    </div>
  );
}

/** Rows can add rules when the DNS settings are available to this person; the log never waits for them. */
function DeviceQueryLog({ deviceId }: { deviceId: string }) {
  const access = useNetworkAccess();
  const log = <QueryLog deviceId={deviceId} />;
  if (access.state !== "ready") return log;
  return (
    <DnsManagementScope householdId={access.household.id} optional quiet>
      {log}
    </DnsManagementScope>
  );
}
