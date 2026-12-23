import type { DnsDeviceSettings, NetworkDevice } from "@/api/types";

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

/** What a device does differently from the rest of the home, for its line in the list. */
export function deviceDnsSummary(settings: DnsDeviceSettings): string {
  const parts = [
    settings.filtering_enabled ? null : "block lists off",
    settings.log_queries ? null : "not recorded",
    settings.safe_search ? `safe search ${settings.safe_search.enabled ? "on" : "off"}` : null,
    settings.upstream_settings ? "own DNS servers" : null,
    settings.client_addresses?.length ? "own address" : null,
  ].filter((part) => part !== null);
  const text = parts.join(", ");
  return text ? text.charAt(0).toUpperCase() + text.slice(1) : "Same as the household";
}
