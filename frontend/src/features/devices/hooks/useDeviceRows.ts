import { agentObservationsSchema, combineAgentNetwork } from "../lib/agentNetwork";
import { deviceLinksSchema, mergeDeviceRows } from "../lib/deviceLinks";
import { useNow } from "@/features/network/lib/useNow";
import { get } from "@/api/client";
import { routerObservationsSchema } from "@/api/endpoints/routerObservations";
import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { networkQueries } from "@/api/queries/network";
import { useAgents } from "@/app/providers/useAgents";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { buildDeviceRows, type DeviceRow } from "@/features/devices/lib/deviceModel";
import { nameDevices } from "@/features/devices/lib/deviceName";

const NO_AGENTS: never[] = [];

/**
 * Every device, from the live agents plus the household inventory when the server has one. Without
 * an inventory (or without access to it) the list is simply the agents, so the page works anywhere.
 */
export function useDeviceRows(): {
  rows: DeviceRow[];
  loading: boolean;
  /** The agents could not be loaded at all, so a device missing from `rows` may well exist. */
  failed: boolean;
  hasHousehold: boolean;
  partialError: boolean;
} {
  const { agents, initialized, loadFailed } = useAgents();
  const now = useNow();
  const access = useNetworkAccess();
  const household = access.state === "ready" ? access.household.id : null;
  const enabled = household !== null;
  const id = household ?? "";

  const agentNetwork = useQuery({
    queryKey: ["network", id, "agent-observations"],
    queryFn: async () =>
      agentObservationsSchema.parse(await get(`/network/households/${id}/agent-observations`)),
    enabled,
    refetchInterval: 30000,
    retry: false,
  });
  const links = useQuery({
    queryKey: ["network", id, "device-links"],
    queryFn: async () =>
      deviceLinksSchema.parse(await get(`/network/households/${id}/device-links`)),
    enabled,
    retry: false,
  });
  const persons = useQuery({ ...networkQueries.persons(id), enabled });
  const devices = useQuery({ ...networkQueries.devices(id), enabled });
  const assignments = useQuery({ ...networkQueries.assignments(id), enabled });
  const connections = useQuery({ ...networkQueries.connections(id), enabled });

  const inventoryLoading =
    access.state === "loading" ||
    (enabled &&
      [persons, devices, assignments, connections, links].some((query) => query.isPending));

  const router = useQuery({
    queryKey: ["network", id, "router-observations"],
    queryFn: async () =>
      routerObservationsSchema.parse(await get(`/network/households/${id}/router-observations`)),
    enabled,
    refetchInterval: 30000,
    retry: false,
  });
  const rows = useMemo(
    () =>
      buildDeviceRows({
        agents: initialized ? Object.values(agents) : NO_AGENTS,
        persons: persons.data?.persons ?? [],
        devices: devices.data?.devices ?? [],
        assignments: assignments.data?.assignments ?? [],
        connections: connections.data?.connections ?? [],
      }).map((row) => {
        const matches =
          router.data?.sites.flatMap((site) =>
            site.snapshot.clients
              .filter((c) => c.device_id === row.deviceId)
              .map((c) => {
                const trafficAvailable =
                  site.snapshot.traffic_status === "available" && c.applications.length > 0;
                const downloaded = c.applications.reduce((n, app) => n + app.received_bytes, 0);
                const uploaded = c.applications.reduce((n, app) => n + app.transmitted_bytes, 0);
                const named = [...c.applications]
                  .filter((app) => app.name && app.received_bytes + app.transmitted_bytes > 0)
                  .sort(
                    (a, b) =>
                      b.received_bytes +
                      b.transmitted_bytes -
                      a.received_bytes -
                      a.transmitted_bytes,
                  );
                const useful = named.filter(
                  (app) =>
                    !/^(SSL\/TLS|QUIC|DNS|STUN|HTTP|HTTPS|HTTP Protocol over TLS SSL|World Wide Web HTTP)$/i.test(
                      app.name!,
                    ),
                );
                const lastSeen = c.last_seen === null ? NaN : c.last_seen * 1000;
                // Advance the last successful server clock locally, so an old cached
                // snapshot cannot keep a card connected forever after polling fails.
                const serverNow =
                  Date.parse(router.data!.server_as_of) + Math.max(0, now - router.dataUpdatedAt);
                return {
                  address: c.address,
                  lastSeenAt:
                    Number.isFinite(lastSeen) && lastSeen > 0 && lastSeen <= 8_640_000_000_000_000
                      ? new Date(lastSeen).toISOString()
                      : null,
                  downloadedBytes:
                    trafficAvailable && Number.isSafeInteger(downloaded) ? downloaded : null,
                  uploadedBytes:
                    trafficAvailable && Number.isSafeInteger(uploaded) ? uploaded : null,
                  topApplications: trafficAvailable
                    ? [...new Set((useful.length ? useful : named).map((app) => app.name!))].slice(
                        0,
                        3,
                      )
                    : [],
                  observedAt: site.observed_at,
                  recent:
                    c.connected !== false &&
                    !site.stale &&
                    serverNow - Date.parse(site.observed_at) <= 180000 &&
                    c.last_seen !== null &&
                    serverNow / 1000 - c.last_seen <= 120 &&
                    serverNow / 1000 - c.last_seen >= -60,
                };
              }),
          ) ?? [];
        matches.sort((a, b) => Date.parse(b.observedAt) - Date.parse(a.observedAt));
        return matches.length ? { ...row, router: matches[0] } : row;
      }),
    [
      router.data,
      router.dataUpdatedAt,
      now,
      agents,
      initialized,
      persons.data,
      devices.data,
      assignments.data,
      connections.data,
    ],
  );

  const grouped = useMemo(() => mergeDeviceRows(rows, links.data?.links ?? []), [rows, links.data]);
  const combined = useMemo(
    () =>
      nameDevices(
        combineAgentNetwork(
          grouped,
          (agentNetwork.data?.bindings ?? []).filter(
            (b) =>
              now - agentNetwork.dataUpdatedAt < 660000 &&
              Date.parse(agentNetwork.data!.server_as_of) +
                Math.max(0, now - agentNetwork.dataUpdatedAt) -
                Date.parse(b.observed_at) <=
                660000,
          ),
          agentNetwork.data
            ? Date.parse(agentNetwork.data.server_as_of) +
                Math.max(0, now - agentNetwork.dataUpdatedAt)
            : now,
          agentNetwork.data?.identities ?? [],
        ),
        agents,
      ),
    [grouped, agentNetwork.data, agentNetwork.dataUpdatedAt, now, agents],
  );
  return {
    rows: combined,
    loading: (!initialized && !loadFailed) || inventoryLoading,
    failed: !initialized && loadFailed,
    hasHousehold: enabled,
    partialError:
      access.state === "error" ||
      (enabled &&
        [persons, devices, assignments, connections, links, router, agentNetwork].some(
          (q) => q.isError,
        )),
  };
}
