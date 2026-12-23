import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router-dom";

const source = (path: string) => new URL(`../../frontend/src/${path}`, import.meta.url).pathname;
let online = true;
let mounts: string[] = [];
let picture: { src: string; at: number } | null = null;
const still = { src: "data:image/jpeg;base64,", at: 0 };
const agent = { id: "pc", online: true, last_seen: "2026-12-03T01:38:00Z" };
mock.module(source("app/providers/useAgents.ts"), () => ({
  useAgents: () => ({
    agents: { pc: { ...agent, online }, other: { ...agent, id: "other", online } },
    agentInfo: {},
    liveStatus: {},
    send: () => {},
  }),
}));
mock.module(source("app/providers/useSession.ts"), () => ({
  useSession: () => ({ user: { id: "admin", role: "admin" } }),
}));
mock.module(source("features/agent-detail/useResolvedAgentInfo.ts"), () => ({
  useResolvedAgentInfo: () => ({ resolvedInfo: null }),
}));
mock.module(source("features/activity/useAgentActivitySessions.ts"), () => ({
  useAgentActivitySessions: () => ({ sessions: [], loading: false }),
}));
mock.module(source("features/agent-settings/useDeviceModuleGrants.ts"), () => ({
  useDeviceModuleGrants: () => ({ granted: () => true, noneGranted: false }),
}));
mock.module(source("features/remote/components/ScreenTab.tsx"), () => ({
  ScreenTab: ({ agentId, streamActive }: { agentId: string; streamActive: boolean }) => {
    useEffect(() => {
      mounts.push(agentId);
    }, [agentId]);
    return createElement("div", { "data-screen": agentId, "data-streaming": streamActive });
  },
}));
mock.module(source("features/devices/lib/devicePicture.ts"), () => ({
  useDevicePicture: () => picture,
  rememberPicture: () => {},
  markPictureMissing: () => {},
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
  // jsdom has no media queries or animations; this is the reduced-motion path.
  window.matchMedia = (() => ({ matches: true })) as unknown as typeof window.matchMedia;
  container = document.getElementById("app") as HTMLDivElement;
  root = createRoot(container);
  online = true;
  mounts = [];
  picture = null;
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
  const screen = stage();
  return screen ? screen.closest("[inert]") !== null : undefined;
}
test("shows the live screen first, keeps it through a reconnect, and removes it when the device stays away", async () => {
  const waits: (() => void)[] = [];
  await render();
  expect(stageHidden()).toBe(false);
  const vitals = container.querySelector("[data-vitals]")!;
  expect(stage()!.compareDocumentPosition(vitals)).toBe(
    dom.window.Node.DOCUMENT_POSITION_FOLLOWING,
  );
  expect(container.textContent).not.toContain("Active time today");
  window.setTimeout = ((done: () => void) => waits.push(done)) as unknown as typeof setTimeout;
  online = false;
  await render();
  expect(stageHidden()).toBe(false);
  online = true;
  await render();
  expect(mounts).toEqual(["pc"]);
  online = false;
  await render();
  await act(async () => waits.forEach((done) => done()));
  expect(stageHidden()).toBeUndefined();
  expect(container.textContent).toContain("Review history");
});
test("reviewing history stays in place across reconnects, and clears when switching devices", async () => {
  await render();
  await act(async () => (container.querySelector("[data-review]") as HTMLButtonElement).click());
  expect(stageHidden()).toBe(true);
  online = false;
  await render();
  online = true;
  await render();
  expect(stageHidden()).toBe(true);
  expect(container.textContent).toContain("Show live screen");
  await render("other");
  expect(stageHidden()).toBe(false);
});

test("the screen stops streaming while history is reviewed, without starting over", async () => {
  await render();
  const streaming = () => stage()!.querySelector("[data-screen]")!.getAttribute("data-streaming");
  expect(streaming()).toBe("true");
  await act(async () => (container.querySelector("[data-review]") as HTMLButtonElement).click());
  expect(streaming()).toBe("false");
  const back = [...container.querySelectorAll("button")].find(
    (button) => button.textContent === "Show live screen",
  )!;
  await act(async () => back.click());
  expect(streaming()).toBe("true");
  expect(mounts).toEqual(["pc"]);
});

test("another device gets its own screen, never the last one's control", async () => {
  await render();
  await render("other");
  expect(mounts).toEqual(["pc", "other"]);
});

test("an offline device shows its last screen, until history is reviewed", async () => {
  picture = still;
  online = false;
  await render();
  const last = () => container.querySelector('section[aria-label="Last screen"]');
  expect(last()).not.toBeNull();
  await act(async () => (container.querySelector("[data-review]") as HTMLButtonElement).click());
  expect(last()).toBeNull();
});
