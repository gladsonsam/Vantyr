import { ConnectionNotice } from "@/features/devices/components/ConnectionNotice";
import { QueryLog } from "@/features/devices/components/dns/QueryLog";
import { HttpsInspectionCard } from "@/features/devices/components/proxy/HttpsInspectionCard";
import { ProxyStatsCard } from "@/features/devices/components/proxy/ProxyStatsCard";
import { SignInCard } from "@/features/devices/components/proxy/SignInCard";
import { RunCheck } from "@/features/devices/components/RunCheck";
import { useDevice } from "@/features/devices/deviceContext";

/** This device as the Vantyr proxy sees it: how much it sends, the log, how it signs in, and inspection. */
export function DeviceProxyPage() {
  const device = useDevice();
  const { deviceId } = device;
  return (
    <div className="space-y-6">
      <ConnectionNotice
        connection={device.connections.proxy}
        title="The proxy stopped hearing from this device"
      />
      {deviceId ? (
        <>
          <ProxyStatsCard
            deviceId={deviceId}
            action={<RunCheck deviceId={deviceId} kind="proxy" />}
          />
          <QueryLog deviceId={deviceId} source="proxy" />
        </>
      ) : null}
      <div className="grid items-start gap-6 lg:grid-cols-2">
        <SignInCard label={device.label} />
        <HttpsInspectionCard label={device.label} />
      </div>
    </div>
  );
}
