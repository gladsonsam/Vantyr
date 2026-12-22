import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router-dom";

const source = (path: string) => new URL(`../../frontend/src/${path}`, import.meta.url).pathname;
let online = true;
let streaming = true;
let failed = false;
let granted = true;
const agent = { id: "pc", online: true, last_seen: "2026-12-03T01:38:00Z" };
mock.module(source("app/providers/useAgents.ts"), () => ({
  useAgents: () => ({
    agents: { pc: { ...agent, online }, other: { ...agent, online } },
    agentInfo: {},
    liveStatus: {},
  }),
}));
mock.module(source("app/providers/useSession.ts"), () => ({
  useSession: () => ({ user: { role: "admin" } }),
}));
mock.module(source("features/agent-detail/useResolvedAgentInfo.ts"), () => ({
  useResolvedAgentInfo: () => ({ resolvedInfo: null }),
}));
mock.module(source("features/activity/useAgentActivitySessions.ts"), () => ({
  useAgentActivitySessions: () => ({ sessions: [], loading: false }),
}));
mock.module(source("features/agent-settings/useDeviceModuleGrants.ts"), () => ({
  useDeviceModuleGrants: () => ({ granted: () => granted, noneGranted: false }),
}));
mock.module(source("features/remote/hooks/useScreenStream.ts"), () => ({
  useScreenStream: () => ({
    session: "stream",
    streaming,
    error: failed,
    stalled: false,
    frames: { selfLive: false, render: () => null },
  }),
}));
mock.module(source("components/common/AppIcon.tsx"), () => ({ AppIcon: () => null }));
mock.module(source("features/agent-detail/components/AgentVitals.tsx"), () => ({
  AgentVitals: () => createElement("div", { "data-vitals": true }),
}));
mock.module(source("features/devices/components/OverviewStats.tsx"), () => ({
  OverviewDnsStats: () => null,
}));
mock.module(source("features/devices/components/OverviewHistory.tsx"), () => ({
  OverviewHistory: ({ onReview }: { onReview: () => void }) =>
    createElement("button", { onClick: onReview, "data-review": true }, "Review history"),
}));
const { OverviewAgent } =
  await import("../../frontend/src/features/devices/components/OverviewAgent");
let dom: JSDOM;
let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  dom = new JSDOM('<!doctype html><div id="app"></div>', { url: "http://localhost" });
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    navigator: dom.window.navigator,
    HTMLElement: dom.window.HTMLElement,
    IS_REACT_ACT_ENVIRONMENT: true,
  });
  container = document.getElementById("app") as HTMLDivElement;
  root = createRoot(container);
  online = true;
  streaming = true;
  failed = false;
  granted = true;
});
afterEach(async () => {
  await act(async () => root.unmount());
  dom.window.close();
});
async function render(agentId = "pc") {
  await act(async () =>
    root.render(
      createElement(
        MemoryRouter,
        null,
        createElement(OverviewAgent, { agentId, base: "/devices/pc", dnsDeviceId: null }),
      ),
    ),
  );
}
function stage() {
  return container.querySelector('section[aria-label="Screen"]');
}
function stageHidden() {
  return stage()?.closest("[aria-hidden]")?.getAttribute("aria-hidden");
}
test("shows the live screen first, and removes its stage when the device is offline", async () => {
  await render();
  expect(stageHidden()).toBe("false");
  const vitals = container.querySelector("[data-vitals]")!;
  expect(stage()!.compareDocumentPosition(vitals)).toBe(
    dom.window.Node.DOCUMENT_POSITION_FOLLOWING,
  );
  expect(container.textContent).not.toContain("Active time today");
  online = false;
  await render();
  expect(stageHidden()).toBeUndefined();
  expect(container.textContent).toContain("Review history");
});
test("failed capture collapses the screen without hiding history; retry reopens the stage", async () => {
  streaming = false;
  failed = true;
  await render();
  expect(stageHidden()).toBe("true");
  expect(container.textContent).toContain("Couldn’t reach the screen.");
  streaming = true;
  failed = false;
  const retry = [...container.querySelectorAll("button")].find((b) =>
    b.textContent?.includes("Retry"),
  )!;
  await act(async () => retry.click());
  expect(stageHidden()).toBe("false");
});
test("reviewing history stays in place across reconnects, and clears when switching devices", async () => {
  await render();
  await act(async () => (container.querySelector("[data-review]") as HTMLButtonElement).click());
  expect(stageHidden()).toBe("true");
  online = false;
  await render();
  online = true;
  await render();
  expect(stageHidden()).toBe("true");
  expect(container.textContent).toContain("Show live screen");
  await render("other");
  expect(stageHidden()).toBe("false");
});

test("a device with live screen disabled goes directly to history", async () => {
  granted = false;
  await render();
  expect(stageHidden()).toBe("true");
  expect(container.textContent).toContain("Live screen is off on this device.");
  expect(container.textContent).toContain("Review history");
});

test("a stream that never supplies a picture falls back to history and can recover", async () => {
  streaming = false;
  let expire: (() => void) | undefined;
  const original = window.setTimeout.bind(window);
  window.setTimeout = ((handler: TimerHandler, delay?: number, ...args: unknown[]) => {
    if (delay === 12_000 && typeof handler === "function") expire = handler as () => void;
    return original(handler, delay, ...args);
  }) as typeof window.setTimeout;
  await render();
  expect(stageHidden()).toBe("false");
  expect(expire).toBeDefined();
  await act(async () => expire!());
  expect(stageHidden()).toBe("true");
  streaming = true;
  await render();
  expect(stageHidden()).toBe("false");
});
