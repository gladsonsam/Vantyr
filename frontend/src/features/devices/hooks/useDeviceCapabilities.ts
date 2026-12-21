import { useQuery } from "@tanstack/react-query";
import { networkQueries } from "@/api/queries/network";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";

/** The household the signed-in person may manage devices in, or "" when they have no such grant. */
export function useRemovalHome(): string {
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const grant = useQuery({
    ...networkQueries.grants(home),
    enabled: !!home,
    retry: false,
    staleTime: 60000,
  });
  return grant.isSuccess ? home : "";
}

/** Whether the signed-in person may label who uses this device (a household grant is needed). */
export function useCanAssignPeople(device: DeviceRow): boolean {
  const home = useRemovalHome();
  return !!home && !!device.deviceId;
}

/** Merging needs a household and a device that belongs to it. */
export function useCanMergeDevices(device: DeviceRow): boolean {
  const access = useNetworkAccess();
  return access.state === "ready" && !!access.household.id && !!device.deviceId;
}

/** Whether this device can be removed from the list: household devices only, never an agent. */
export function useCanRemoveDevice(device: DeviceRow): boolean {
  const home = useRemovalHome();
  return !!home && !!device.deviceId && !device.agentId;
}
