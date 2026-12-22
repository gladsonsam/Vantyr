import type {
  DeviceModuleGrant,
  DeviceModuleId,
  DeviceModuleStatus,
  ModuleStopRequest,
} from "@/api/types";
import { MODULE_LABELS, moduleLabel } from "@vantyr/ui/lib/moduleLabels";

// Typed against the server's module catalogue, so a new module is a compile error until it has a label.
const labels: Record<DeviceModuleId, string> = MODULE_LABELS;
export const DEVICE_MODULE_NAMES = Object.keys(labels) as DeviceModuleId[];
export { moduleLabel };

const STOP_IN_FLIGHT = ["queued", "pending", "sent"];

/** The device answered that the module is off. */
export function stopConfirmed(status: string): boolean {
  return ["disabled", "duplicate", "confirmed", "acknowledged"].includes(status);
}

/** Where a request to turn a module off stands. */
export function stopRequestLabel(status: string): string {
  if (stopConfirmed(status)) return "Turned off";
  if (status === "stale" || status === "conflict")
    return "Changed on the device meanwhile. Refresh and try again";
  if (status === "error" || status === "failed") return "Couldn’t turn off";
  return "Waiting for the device";
}

/** The newest request for a module; the server lists waiting ones first, then newest first. */
function latestRequest(status: DeviceModuleStatus, module: string): ModuleStopRequest | undefined {
  return status.pending.find((request) => request.module === module);
}

/**
 * The requests worth a line: waiting for the device, or refused while the module is still on. The
 * server keeps old ones too, and those say nothing about now.
 */
export function openStopRequests(status: DeviceModuleStatus): ModuleStopRequest[] {
  return status.pending.filter((request) => {
    if (latestRequest(status, request.module) !== request || stopConfirmed(request.status))
      return false;
    if (STOP_IN_FLIGHT.includes(request.status)) return true;
    return Boolean(status.state?.modules.find((m) => m.module === request.module)?.enabled);
  });
}

export function stopInFlight(status: DeviceModuleStatus, grant: DeviceModuleGrant): boolean {
  return status.pending.some(
    (request) =>
      request.module === grant.module &&
      request.expected_revision === grant.revision &&
      STOP_IN_FLIGHT.includes(request.status),
  );
}

/** Why a module is off, for its switch: the device may confirm "off" before its last work has ended. */
export function offReason(status: DeviceModuleStatus, module: string): string {
  return latestRequest(status, module)?.stop_status === "local_barrier_timeout"
    ? "Off, but some of its work was still finishing. Turn it on at the device"
    : "Turn it on at the device";
}

export type ModuleGroupId = "monitoring" | "remote" | "device" | "system";

/** Typed against the module catalogue: a new module is a compile error until it has a group. */
const MODULE_GROUP_OF: Record<DeviceModuleId, ModuleGroupId> = {
  keyboard_text: "monitoring",
  idle_activity: "monitoring",
  window_activity: "monitoring",
  browser_urls: "monitoring",
  recall: "monitoring",
  live_screen: "remote",
  live_audio: "remote",
  remote_input: "remote",
  clipboard: "remote",
  files: "device",
  terminal: "device",
  scripts: "device",
  logs: "device",
  software_inventory: "system",
  resource_metrics: "system",
  system_info: "system",
  system_control: "system",
  app_policy: "system",
  network_policy: "system",
};

export const MODULE_GROUPS: { id: ModuleGroupId; label: string }[] = [
  { id: "monitoring", label: "Monitoring" },
  { id: "remote", label: "Remote control" },
  { id: "device", label: "Device access" },
  { id: "system", label: "System and policy" },
];

export function moduleGroup(module: string): ModuleGroupId {
  return (MODULE_GROUP_OF as Record<string, ModuleGroupId | undefined>)[module] ?? "system";
}

/** What the device's own report says about a module. `stopping` is a stop request still waiting for the device. */
export type ModuleStateKind = "on" | "off" | "unavailable" | "stopping";

export function moduleStateKind(grant: DeviceModuleGrant, stopPending: boolean): ModuleStateKind {
  if (!grant.available) return "unavailable";
  if (!grant.enabled) return "off";
  return stopPending ? "stopping" : "on";
}
