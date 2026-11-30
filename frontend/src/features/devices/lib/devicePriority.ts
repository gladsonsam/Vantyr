import type { FleetSort } from "@/features/fleet/lib/fleetSort";
import { devicePresentation } from "./deviceIcons";
import { connectedCount, type DeviceRow } from "./deviceModel";

/**
 * How prominently a device is listed. Devices running the Vantyr agent come first because they carry
 * the most detail and controls, then the phones, laptops, computers and tablets people use, then
 * everything else on the network (cameras, TVs, speakers, smart-home gear, unknown devices).
 */
export type DeviceTier = "agent" | "personal" | "other";

export const DEVICE_TIERS: readonly DeviceTier[] = ["agent", "personal", "other"];

const PERSONAL_KINDS = new Set(["Phone", "Laptop", "Computer", "Tablet"]);

/** The tier of a device that is listed without an agent card. */
export function deviceTier(row: Pick<DeviceRow, "type" | "label">): Exclude<DeviceTier, "agent"> {
  return PERSONAL_KINDS.has(devicePresentation(row.type, row.label).label) ? "personal" : "other";
}

const naturalName = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

/**
 * Honor the selected ordering inside each visibility tier. Unknown timestamps stay last;
 * a stable key breaks ties. Agent version has no value for devices without an agent.
 */
/** Actual device/client observations, never the time a snapshot was fetched. */
export function deviceLastSeen(row: DeviceRow): string | null {
  return (
    [row.router?.lastSeenAt, ...Object.values(row.connections).map((c) => c.lastSeenAt)]
      .filter((v): v is string => !!v && Number.isFinite(Date.parse(v)))
      .sort((a, b) => Date.parse(b) - Date.parse(a))[0] ?? null
  );
}
export function sortTierDevices(rows: readonly DeviceRow[], sort: FleetSort): DeviceRow[] {
  const direction = sort.direction === "desc" ? -1 : 1;
  return [...rows].sort((a, b) => {
    if (sort.key === "last_seen" || sort.key === "first_seen") {
      const av = Date.parse((sort.key === "last_seen" ? deviceLastSeen(a) : a.createdAt) ?? "");
      const bv = Date.parse((sort.key === "last_seen" ? deviceLastSeen(b) : b.createdAt) ?? "");
      const aMissing = !Number.isFinite(av),
        bMissing = !Number.isFinite(bv);
      if (aMissing !== bMissing) return aMissing ? 1 : -1;
      if (!aMissing && !bMissing && av !== bv) return direction * (av - bv);
    }
    const live =
      sort.key === "connectivity"
        ? Number(connectedCount(b) > 0) - Number(connectedCount(a) > 0)
        : 0;
    const name = naturalName.compare(a.label.trim() || a.key, b.label.trim() || b.key);
    return direction * (live || name) || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0);
  });
}

/** Splits agentless devices into their tiers, each sorted. */
export function groupAgentlessDevices(
  rows: readonly DeviceRow[],
  sort: FleetSort,
): Record<Exclude<DeviceTier, "agent">, DeviceRow[]> {
  const personal: DeviceRow[] = [];
  const other: DeviceRow[] = [];
  for (const row of rows) (deviceTier(row) === "personal" ? personal : other).push(row);
  return { personal: sortTierDevices(personal, sort), other: sortTierDevices(other, sort) };
}
