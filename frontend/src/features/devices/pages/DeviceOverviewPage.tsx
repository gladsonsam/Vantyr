import { AgentDnsActivity, RouterDeviceActivity } from "../components/RouterDeviceActivity";
import { StatCard } from "@/components/common/StatCard";
import { useDevice } from "@/features/devices/deviceContext";
import { ConnectionCard } from "@/features/devices/components/ConnectionCard";
import { DeviceDecisions } from "@/features/devices/components/DeviceDecisions";
import { DeviceRules } from "@/features/devices/components/DeviceRules";
import { OverviewCard } from "@/features/devices/components/OverviewCard";
import { OverviewAgent } from "@/features/devices/components/OverviewAgent";
import { OverviewDnsStats, OverviewProxyStats } from "@/features/devices/components/OverviewStats";
import { CONNECTION_KINDS, connectedCount } from "@/features/devices/lib/deviceModel";
import { TimeAgo } from "@/features/network/components/TimeAgo";

/** Built from whatever the device is connected through: the figures, the connections, then what happened and what applies. */
export function DeviceOverviewPage() {
  const device = useDevice();
  const base = `/devices/${device.key}`;
  // Only the connections this device has; a device that connects another way is not missing anything.
  const present = CONNECTION_KINDS.filter((kind) => device.connections[kind].state !== "none");
  const lastSeen = present
    .map((kind) => device.connections[kind].lastSeenAt)
    .filter((at): at is string => Boolean(at))
    .sort()
    .pop();
  const hasAgent = device.connections.agent.state !== "none" && device.agentId !== null;
  if (device.router && device.deviceId)
    return (
      <div className="space-y-8">
        {hasAgent && device.agentId ? (
          <OverviewAgent agentId={device.agentId} base={base} dnsDeviceId={null} />
        ) : null}
        <RouterDeviceActivity deviceId={device.deviceId} />
        {device.agentNetwork?.length ? <AgentDnsActivity /> : null}
      </div>
    );
  return (
    <div className="space-y-6">
      <DeviceOverviewFigures device={device} base={base} lastSeen={lastSeen} />
      {device.agentNetwork?.length ? <AgentDnsActivity /> : null}
      <DeviceFiltering device={device} base={base} />
      <DeviceConnections device={device} base={base} present={present} />
    </div>
  );
}

/** Recent decisions and the rules behind them, for a device whose DNS or web traffic is filtered. */
function DeviceFiltering({ device, base }: { device: ReturnType<typeof useDevice>; base: string }) {
  const hasDns = device.connections.dns.state !== "none";
  const hasProxy = device.connections.proxy.state !== "none";
  if (!device.deviceId || !(hasDns || hasProxy)) return null;
  return (
    <div className="grid gap-5 lg:grid-cols-2">
      <DeviceDecisions
        deviceId={device.deviceId}
        limit={5}
        compact
        className="h-full"
        viewAllTo={hasDns ? `${base}/dns` : undefined}
      />
      <DeviceRules
        deviceId={device.deviceId}
        summary
        className="h-full"
        personIds={device.people.map((p) => p.person.id)}
      />
    </div>
  );
}

function DeviceConnections({
  device,
  base,
  present,
}: {
  device: ReturnType<typeof useDevice>;
  base: string;
  present: (typeof CONNECTION_KINDS)[number][];
}) {
  // The header already says that a single healthy connection is up.
  if (
    present.length <= 1 &&
    present.every((kind) => device.connections[kind].state === "connected")
  )
    return null;
  return (
    <OverviewCard title="Connections">
      <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
        {present.map((kind) => (
          <ConnectionCard
            key={kind}
            connection={device.connections[kind]}
            to={`${base}/${kind}`}
            deviceId={device.deviceId}
            deviceLabel={device.label}
          />
        ))}
      </div>
    </OverviewCard>
  );
}

function DeviceOverviewFigures({
  device,
  base,
  lastSeen,
}: {
  device: ReturnType<typeof useDevice>;
  base: string;
  lastSeen: string | undefined;
}) {
  const hasAgent = device.connections.agent.state !== "none" && device.agentId !== null;
  const showDns = device.connections.dns.state !== "none" && device.deviceId !== null;
  const showProxy = device.connections.proxy.state !== "none" && device.deviceId !== null;
  if (hasAgent && device.agentId)
    return (
      <OverviewAgent
        agentId={device.agentId}
        base={base}
        dnsDeviceId={showDns && !device.agentNetwork?.length ? device.deviceId : null}
      />
    );
  if (showDns && device.deviceId) return <OverviewDnsStats deviceId={device.deviceId} />;
  if (showProxy && device.deviceId) return <OverviewProxyStats deviceId={device.deviceId} />;
  return (
    <div className="grid grid-cols-2 gap-3 max-lg:[&>:nth-child(3):last-child]:col-span-2 sm:gap-5 lg:grid-cols-3">
      <StatCard label="Reporting" value={connectedCount(device)} hue="text-primary" />
      <StatCard label="People" value={device.people.length} hue="text-info" />
      <StatCard
        label="Last seen"
        value={lastSeen ? <TimeAgo iso={lastSeen} /> : "—"}
        hue="text-warning"
      />
    </div>
  );
}
