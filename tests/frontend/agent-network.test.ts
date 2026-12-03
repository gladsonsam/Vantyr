import { expect, test } from "bun:test";
import {
  combineAgentNetwork,
  type AgentNetworkBinding,
} from "../../frontend/src/features/devices/lib/agentNetwork";
import type { DeviceRow } from "../../frontend/src/features/devices/lib/deviceModel";
const now = Date.parse("2026-12-03T04:00:00Z");
const row = (key: string, agentId: string | null, mac?: string): DeviceRow => ({
  key,
  agentId,
  deviceId: mac ? key : null,
  canonicalKey: mac,
  origin: mac ? "household" : "unclaimed_agent",
  label: key,
  type: "computer",
  people: [],
  shared: false,
  connections: Object.fromEntries(
    ["agent", "dns", "proxy"].map((kind) => [
      kind,
      {
        kind,
        state: kind === "agent" && agentId ? "connected" : "none",
        lastSeenAt: null,
        provenance: null,
        capabilities: [],
      },
    ]),
  ) as DeviceRow["connections"],
});
const binding: AgentNetworkBinding = {
  agent_id: "agent",
  mac: "2cf05da8af07",
  address: "192.168.20.148",
  since: new Date(now - 1000).toISOString(),
  observed_at: new Date(now).toISOString(),
  last_dns_seen: new Date(now).toISOString(),
};
test("agent absent from router shows DNS without inventing household membership", () => {
  const [combined] = combineAgentNetwork([row("agent:agent", "agent")], [binding], now);
  expect(combined.deviceId).toBeNull();
  expect(combined.connections.dns.state).toBe("connected");
  expect(combined.agentNetwork?.[0].address).toBe("192.168.20.148");
  expect(
    combineAgentNetwork([row("agent:agent", "agent")], [binding], now + 121000)[0].connections.dns
      .state,
  ).toBe("stale");
});
test("unique MAC combines presentation and retains original inventory authority", () => {
  const devices = [row("agent:agent", "agent"), row("network", null, binding.mac)];
  const [combined] = combineAgentNetwork(devices, [binding], now);
  expect(combined.key).toBe("network");
  expect(combined.agentId).toBe("agent");
  expect(combined.deviceId).toBe("network");
  expect(devices[1].agentId).toBeNull();
  const offline = combineAgentNetwork(devices, [], now, [
    { agent_id: "agent", macs: [binding.mac] },
  ]);
  expect(offline).toHaveLength(1);
  expect(offline[0].agentId).toBe("agent");
  expect(offline[0].agentNetwork).toEqual([]);
});
test("ambiguous MACs, multiple adapters and explicit links never silently swallow identities", () => {
  const agent = row("agent:agent", "agent");
  const network = row("network", null, binding.mac);
  expect(
    combineAgentNetwork([agent, network], [binding, { ...binding, agent_id: "other" }], now),
  ).toHaveLength(2);
  expect(
    combineAgentNetwork([agent, network, row("duplicate", null, binding.mac)], [binding], now),
  ).toHaveLength(3);
  const linked = { ...network, agentId: "explicit" };
  expect(combineAgentNetwork([agent, linked], [binding], now)).toHaveLength(2);
  // Two agents reporting different adapter MACs of one manually grouped device.
  const grouped = {
    ...network,
    members: [
      { id: "network", label: "network", address: null, canonicalKey: binding.mac },
      { id: "wifi", label: "wifi", address: null, canonicalKey: "aabbccddeeff" },
    ],
  };
  expect(
    combineAgentNetwork([agent, row("agent:other", "other"), grouped], [binding], now, [
      { agent_id: "agent", macs: [binding.mac] },
      { agent_id: "other", macs: ["aabbccddeeff"] },
    ]),
  ).toHaveLength(3);
});
