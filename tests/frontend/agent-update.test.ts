import { expect, test } from "bun:test";
import {
  agentUpdateState,
  UPDATE_TIMEOUT_MS,
} from "../../frontend/src/features/agent-update/agentUpdates";

const base = {
  version: "0.2.1",
  latest: "0.2.2",
  online: true,
  os: "windows" as const,
  request: undefined,
  now: 1_000_000,
};
const request = { at: base.now, from: "0.2.1" };

test("an update is only offered where it can be installed", () => {
  expect(agentUpdateState(base)).toBe("available");
  expect(agentUpdateState({ ...base, version: "0.2.2" })).toBe("none");
  expect(agentUpdateState({ ...base, latest: null })).toBe("none");
  expect(agentUpdateState({ ...base, online: false })).toBe("offline");
  expect(agentUpdateState({ ...base, os: "linux" })).toBe("manual");
});

test("a request counts as running until the version changes or it takes too long", () => {
  const late = base.now + UPDATE_TIMEOUT_MS;
  expect(agentUpdateState({ ...base, request })).toBe("updating");
  expect(agentUpdateState({ ...base, request, online: false })).toBe("updating");
  expect(agentUpdateState({ ...base, request, version: "0.2.2" })).toBe("none");
  expect(agentUpdateState({ ...base, request, now: late })).toBe("failed");
  expect(agentUpdateState({ ...base, request, now: late, online: false })).toBe("offline");
  expect(agentUpdateState({ ...base, request: { ...request, error: "Not connected" } })).toBe(
    "failed",
  );
});

test("a request for an earlier version says nothing about the next one", () => {
  expect(agentUpdateState({ ...base, version: "0.2.2", latest: "0.2.3", request })).toBe(
    "available",
  );
});
