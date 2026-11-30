import { z } from "zod";
import { CONNECTION_KINDS, type DeviceRow } from "./deviceModel";

export const deviceLinksSchema = z.object({
  links: z.array(z.object({ primary_device_id: z.uuid(), secondary_device_id: z.uuid() })),
});
export type DeviceLink = z.infer<typeof deviceLinksSchema>["links"][number];

/** Group presentation only: original connection IDs remain the authority for actions. */
export function mergeDeviceRows(rows: DeviceRow[], links: DeviceLink[]): DeviceRow[] {
  const available = new Map(rows.map((row) => [row.deviceId, row]));
  const hidden = new Set<string>();
  const groups = new Map<string, DeviceRow[]>();
  for (const link of links) {
    const primary = available.get(link.primary_device_id);
    const secondary = available.get(link.secondary_device_id);
    // Never hide an identity if the primary is outside the inventory page.
    if (!primary || !secondary) continue;
    groups.set(primary.key, [...(groups.get(primary.key) ?? [primary]), secondary]);
    hidden.add(secondary.key);
  }
  return rows
    .filter((row) => !hidden.has(row.key))
    .map((row) => {
      const members = groups.get(row.key);
      if (!members) return row;
      const agent = members.find((member) => member.agentId);
      const routers = members.flatMap((member) => (member.router ? [member.router] : []));
      const latest = [...routers].sort(
        (a, b) => Date.parse(b.observedAt) - Date.parse(a.observedAt),
      )[0];
      const sum = (field: "downloadedBytes" | "uploadedBytes") => {
        const known = routers.flatMap((router) => (router[field] == null ? [] : [router[field]!]));
        return known.length ? known.reduce((total, value) => total + value, 0) : null;
      };
      return {
        ...row,
        members: members.map((member) => ({
          id: member.deviceId!,
          label: member.label,
          address: member.router?.address ?? null,
          canonicalKey: member.canonicalKey,
        })),
        agentId: agent?.agentId ?? null,
        people: [
          ...new Map(
            members.flatMap((member) => member.people).map((person) => [person.person.id, person]),
          ).values(),
        ],
        shared: members.some((member) => member.shared),
        connections: Object.fromEntries(
          CONNECTION_KINDS.map((kind) => {
            const ranked = members
              .map((member) => member.connections[kind])
              .sort((a, b) => {
                const rank = { connected: 2, stale: 1, none: 0 };
                return (
                  rank[b.state] - rank[a.state] ||
                  (Date.parse(b.lastSeenAt ?? "") || 0) - (Date.parse(a.lastSeenAt ?? "") || 0)
                );
              });
            return [kind, ranked[0]];
          }),
        ) as DeviceRow["connections"],
        ...(latest
          ? {
              router: {
                ...latest,
                recent: routers.some((router) => router.recent),
                lastSeenAt:
                  routers
                    .map((router) => router.lastSeenAt)
                    .filter((at): at is string => !!at)
                    .sort()
                    .pop() ?? null,
                downloadedBytes: sum("downloadedBytes"),
                uploadedBytes: sum("uploadedBytes"),
                topApplications: [
                  ...new Set(routers.flatMap((router) => router.topApplications ?? [])),
                ].slice(0, 3),
              },
            }
          : {}),
      };
    });
}
