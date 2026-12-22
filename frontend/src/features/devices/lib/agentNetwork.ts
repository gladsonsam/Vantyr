import { z } from "zod";
import type { DeviceRow } from "./deviceModel";

export const agentObservationsSchema = z.object({
  server_as_of: z.string(),
  identities: z.array(z.object({ agent_id: z.uuid(), macs: z.array(z.string()) })),
  bindings: z.array(
    z.object({
      agent_id: z.uuid(),
      mac: z.string(),
      address: z.string(),
      since: z.string(),
      observed_at: z.string(),
      last_dns_seen: z.string().nullable(),
    }),
  ),
});
export type AgentNetworkBinding = z.infer<typeof agentObservationsSchema>["bindings"][number];

/** Presentation evidence only. Never creates enrollment, assignments or policy identity. */
export function combineAgentNetwork(
  rows: DeviceRow[],
  bindings: AgentNetworkBinding[],
  now = Date.now(),
  identities: { agent_id: string; macs: string[] }[] = [],
): DeviceRow[] {
  const identityByAgent = new Map(identities.map((i) => [i.agent_id, i]));
  const hidden = new Set<string>();
  const replacements = new Map<string, DeviceRow>();
  for (const agent of rows) {
    if (!agent.agentId) continue;
    const evidence = bindings.filter((b) => b.agent_id === agent.agentId);
    const identity = identityByAgent.get(agent.agentId);
    if (!evidence.length && !identity?.macs.length) continue;
    const dnsSeen = evidence
      .map((b) => b.last_dns_seen)
      .filter((at): at is string => !!at)
      .sort()
      .pop();
    const macs = new Set(identity?.macs ?? evidence.map((b) => b.mac));
    const matches = rows.filter(
      (row) =>
        row.deviceId &&
        !row.agentId &&
        (macs.has(row.canonicalKey ?? "") ||
          row.members?.some((m) => macs.has(m.canonicalKey ?? ""))),
    );
    // Keep conflicting identities separate; explicit links always take precedence.
    const otherAgentClaims =
      bindings.some((b) => b.agent_id !== agent.agentId && macs.has(b.mac)) ||
      identities.some((i) => i.agent_id !== agent.agentId && i.macs.some((mac) => macs.has(mac))) ||
      matches.some((row) =>
        identities.some(
          (i) =>
            i.agent_id !== agent.agentId &&
            i.macs.some(
              (mac) => mac === row.canonicalKey || row.members?.some((m) => m.canonicalKey === mac),
            ),
        ),
      );
    const target =
      !agent.deviceId && matches.length === 1 && !otherAgentClaims ? matches[0] : agent;
    const combined: DeviceRow = {
      ...target,
      agentId: agent.agentId,
      agentNetwork: evidence,
      connections: {
        ...target.connections,
        agent: agent.connections.agent,
        dns:
          target.connections.dns.state === "none" && dnsSeen
            ? {
                kind: "dns",
                state: now - Date.parse(dnsSeen) <= 120000 ? "connected" : "stale",
                lastSeenAt: dnsSeen,
                provenance: "dns",
                capabilities: [],
              }
            : target.connections.dns,
      },
    };
    if (target !== agent) hidden.add(agent.key);
    replacements.set(target.key, combined);
  }
  return rows.filter((row) => !hidden.has(row.key)).map((row) => replacements.get(row.key) ?? row);
}
