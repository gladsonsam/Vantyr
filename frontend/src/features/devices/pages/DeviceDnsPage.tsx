import { ActionNotice } from "@/components/common/ActionNotice";
import { DeviceRules } from "@/features/devices/components/DeviceRules";
import { DnsRequestsCard } from "@/features/devices/components/DnsRequestsCard";
import { QueriesCard } from "@/features/devices/components/dns/QueriesCard";
import { RunCheck } from "@/features/devices/components/RunCheck";
import { useDevice } from "@/features/devices/deviceContext";
import { dnsSilent, type DeviceRow } from "@/features/devices/lib/deviceModel";
import { DnsLog } from "@/features/network/activity/DnsLog";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useNow } from "@/features/network/lib/useNow";

/** This device as Vantyr DNS sees it: how much it asks, the log, and the rules behind it. */
export function DeviceDnsPage() {
  const device = useDevice();
  const { deviceId } = device;
  return (
    <div className="space-y-6">
      <SilentNotice device={device} />
      {deviceId ? (
        <>
          <QueriesCard deviceId={deviceId} action={<RunCheck deviceId={deviceId} kind="dns" />} />
          <DnsLog deviceId={deviceId} />
          <DeviceRules deviceId={deviceId} />
        </>
      ) : (
        <DnsRequestsCard key={device.key} />
      )}
    </div>
  );
}

function SilentNotice({ device }: { device: DeviceRow }) {
  if (!dnsSilent(device, useNow())) return null;
  return (
    <ActionNotice tone="warning" title="This device isn’t using your DNS">
      It’s online, but its last lookup was <TimeAgo iso={device.connections.dns.lastSeenAt} />. It
      may be set to another DNS server.
    </ActionNotice>
  );
}
