import { expect, test } from "bun:test";
import type { Agent } from "../../frontend/src/api/types";
import { agentName, nameDevices } from "../../frontend/src/features/devices/lib/deviceName";
import {
  dnsSilent,
  hasDnsPage,
  type DeviceRow,
} from "../../frontend/src/features/devices/lib/deviceModel";
import { deviceNav } from "../../frontend/src/features/devices/lib/deviceNav";

const now = Date.parse("2026-12-03T12:00:00Z");
const ago = (minutes: number) => new Date(now - minutes * 60_000).toISOString();
const connection = (kind: "agent" | "dns" | "proxy", patch = {}) => ({
  kind,
  state: "none" as const,
  lastSeenAt: null,
  provenance: null,
  capabilities: [],
  ...patch,
});
const row = (patch: Partial<DeviceRow> = {}): DeviceRow => ({
  key: "d1",
  origin: "household",
  deviceId: "d1",
  agentId: null,
  label: "Sitting-Room ff:6c",
  type: "computer",
  people: [],
  shared: false,
  connections: {
    agent: connection("agent"),
    dns: connection("dns"),
    proxy: connection("proxy"),
  },
  ...patch,
});
const agents = { a1: { id: "a1", name: "SITTING-ROOM" } as Agent };

test("a device with an agent goes by the agent's name and stays findable by the router's", () => {
  const [named, other] = nameDevices(
    [row({ agentId: "a1" }), row({ key: "d2", label: "Phone" })],
    agents,
  ).sort((a, b) => a.key.localeCompare(b.key));
  expect(named).toMatchObject({ label: "SITTING-ROOM", networkLabel: "Sitting-Room ff:6c" });
  expect(other.label).toBe("Phone");
});

test("an agent without a name uses what the computer calls itself", () => {
  expect(agentName({ id: "a1", name: " " }, { hostname: "DESK" })).toBe("DESK");
  expect(agentName({ id: "a1", name: "" }, null)).toBe("a1");
});

test("quiet minutes or hours are no reason to warn about DNS", () => {
  const online = (minutes: number) =>
    row({
      connections: {
        agent: connection("agent", { state: "connected" }),
        dns: connection("dns", { state: "stale", lastSeenAt: ago(minutes) }),
        proxy: connection("proxy"),
      },
    });
  expect(dnsSilent(online(6), now)).toBe(false);
  expect(dnsSilent(online(23 * 60), now)).toBe(false);
  expect(dnsSilent(online(25 * 60), now)).toBe(true);
  const off = online(25 * 60);
  off.connections.agent = connection("agent", { state: "stale" });
  expect(dnsSilent(off, now)).toBe(false);
});

test("the DNS page stays while there are no lookups", () => {
  const entries = (device: DeviceRow) =>
    deviceNav(device).flatMap((group) => group.items.map((item) => item.id));
  expect(entries(row())).toContain("dns");
  expect(hasDnsPage(row({ deviceId: null, agentNetwork: [] }))).toBe(true);
  expect(hasDnsPage(row({ deviceId: null }))).toBe(false);
});
