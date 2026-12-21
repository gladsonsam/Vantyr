import type { DeviceRow } from "./deviceModel";

/** The device a `/devices/:deviceKey` address means: its route key, its agent id or a merged member's id. */
export function findDeviceRow(rows: DeviceRow[], deviceKey: string): DeviceRow | undefined {
  return rows.find(
    (candidate) =>
      candidate.key === deviceKey ||
      `agent:${candidate.agentId}` === deviceKey ||
      candidate.members?.some((member) => member.id === deviceKey),
  );
}

/** Whether the device reports through an agent, which is what the agent tools need. */
export function hasAgentTools(row: DeviceRow | undefined): row is DeviceRow & { agentId: string } {
  return Boolean(row?.agentId) && row?.connections.agent.state !== "none";
}
