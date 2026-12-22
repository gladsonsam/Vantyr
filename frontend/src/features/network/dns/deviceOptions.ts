import type { NetworkDevice } from "@/api/types";

export interface DeviceOption {
  id: string;
  label: string;
}

/**
 * Every device, then saved settings whose device is gone: those stay in the list so they can still be
 * removed.
 */
export function deviceOptions(devices: NetworkDevice[], savedIds: string[]): DeviceOption[] {
  const known = new Set(devices.map((device) => device.id));
  return [
    ...devices
      .map(({ id, label }) => ({ id, label }))
      .sort((a, b) => a.label.localeCompare(b.label)),
    ...savedIds
      .filter((id) => !known.has(id))
      .sort()
      .map((id) => ({ id, label: `Removed device ${id.slice(0, 8)}` })),
  ];
}
