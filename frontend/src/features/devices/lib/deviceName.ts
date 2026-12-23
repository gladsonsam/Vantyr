import type { Agent, AgentInfo } from "@/api/types";
import type { DeviceRow } from "./deviceModel";

/** What a device with an agent is called: its agent's name, else what the computer calls itself. */
export function agentName(agent: Pick<Agent, "id" | "name">, info?: AgentInfo | null): string {
  return (
    agent.name?.trim() || info?.config_agent_name?.trim() || info?.hostname?.trim() || agent.id
  );
}

/**
 * Gives every device the one name it goes by everywhere. A home device's own label usually came
 * from the router ("Sitting-Room ff:6c") and nothing says when a person chose it, so the agent's
 * name, which is chosen when it is enrolled, wins whenever there is an agent.
 */
export function nameDevices(rows: DeviceRow[], agents: Record<string, Agent>): DeviceRow[] {
  return rows
    .map((row) => {
      const agent = row.agentId ? agents[row.agentId] : undefined;
      const label = agent ? agentName(agent) : row.label;
      return label === row.label ? row : { ...row, label, networkLabel: row.label };
    })
    .sort((a, b) => a.label.localeCompare(b.label));
}
