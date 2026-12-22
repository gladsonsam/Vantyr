import { useDevice } from "@/features/devices/deviceContext";
import { ConnectionsCard } from "@/features/devices/components/ConnectionsCard";
import { DeviceDecisions } from "@/features/devices/components/DeviceDecisions";
import { DeviceRules } from "@/features/devices/components/DeviceRules";
import { DnsRequestsCard } from "@/features/devices/components/DnsRequestsCard";
import { OverviewAgent } from "@/features/devices/components/OverviewAgent";
import { OverviewDnsStats, OverviewProxyStats } from "@/features/devices/components/OverviewStats";
import { TrafficCard } from "@/features/devices/components/TrafficCard";
import { CONNECTION_KINDS, type DeviceRow } from "@/features/devices/lib/deviceModel";

/** What the device is doing, then its network use, then the rules on it. Sections without data stay out. */
export function DeviceOverviewPage() {
  const device = useDevice();
  const base = `/devices/${device.key}`;
  const agentId = device.connections.agent.state !== "none" ? device.agentId : null;
  const byAddress = Boolean(device.agentNetwork?.length);
  const hasDns = device.connections.dns.state !== "none" && device.deviceId !== null;
  return (
    <div className="space-y-6">
      {agentId ? (
        <OverviewAgent
          agentId={agentId}
          base={base}
          dnsDeviceId={hasDns && !byAddress && !device.router ? device.deviceId : null}
        />
      ) : (
        <NetworkFigures device={device} />
      )}
      {device.router && device.deviceId ? <TrafficCard deviceId={device.deviceId} /> : null}
      {byAddress || device.router ? (
        <DnsRequestsCard key={device.key} by={byAddress ? "agent" : "router"} />
      ) : null}
      {device.router ? null : <Filtering device={device} base={base} />}
      <Connections device={device} base={base} />
    </div>
  );
}

/** Lookups or requests over the last day, whichever way the device reaches us. */
function NetworkFigures({ device }: { device: DeviceRow }) {
  if (!device.deviceId || device.router) return null;
  if (device.connections.dns.state !== "none")
    return <OverviewDnsStats deviceId={device.deviceId} />;
  if (device.connections.proxy.state !== "none")
    return <OverviewProxyStats deviceId={device.deviceId} />;
  return null;
}

function Filtering({ device, base }: { device: DeviceRow; base: string }) {
  const hasDns = device.connections.dns.state !== "none";
  const hasProxy = device.connections.proxy.state !== "none";
  if (!device.deviceId || !(hasDns || hasProxy)) return null;
  return (
    <div className="grid items-start gap-6 lg:grid-cols-2">
      <DeviceDecisions
        deviceId={device.deviceId}
        limit={6}
        viewAllTo={hasDns ? `${base}/dns` : `${base}/proxy`}
      />
      <DeviceRules deviceId={device.deviceId} />
    </div>
  );
}

/** Worth a card only when there is something to compare; the header already has the overall status. */
function Connections({ device, base }: { device: DeviceRow; base: string }) {
  const kinds = CONNECTION_KINDS.filter((kind) => device.connections[kind].state !== "none");
  if (kinds.length < 2) return null;
  return <ConnectionsCard device={device} base={base} kinds={kinds} />;
}
