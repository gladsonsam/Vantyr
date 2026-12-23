import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
const listeners = new Set<(event: unknown) => void>();
const bus = {
  subscribe: (fn: (event: unknown) => void) => {
    listeners.add(fn);
    return () => listeners.delete(fn);
  },
  subscribeStatus: () => () => {},
};
mock.module(
  new URL("../../frontend/src/app/providers/useWsEvent.ts", import.meta.url).pathname,
  () => ({ useWsBus: () => bus }),
);
const { useRemoteControlLease } =
  await import("../../frontend/src/features/remote/hooks/useRemoteControlLease");
const { RemoteStatus } = await import("../../frontend/src/features/remote/components/RemoteStatus");
let dom: JSDOM, root: Root, container: HTMLDivElement;
const sent: Record<string, unknown>[] = [];
const send = (message: unknown) => sent.push(message as Record<string, unknown>);
let session = "00000000-0000-4000-8000-000000000001";
let stamp = { capture_id: "capture-one", geometry_revision: 1 };
let lease: ReturnType<typeof useRemoteControlLease>;
const getStamp = () => stamp;
function Harness() {
  lease = useRemoteControlLease("pc", true, send, {
    captureSession: session,
    getCaptureStamp: getStamp,
  });
  return null;
}
beforeEach(() => {
  dom = new JSDOM('<!doctype html><div id="app"></div>', {
    url: "http://localhost",
    pretendToBeVisual: true,
  });
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    navigator: dom.window.navigator,
    HTMLElement: dom.window.HTMLElement,
    IS_REACT_ACT_ENVIRONMENT: true,
  });
  container = document.getElementById("app") as HTMLDivElement;
  root = createRoot(container);
  sent.length = 0;
  listeners.clear();
  session = "00000000-0000-4000-8000-000000000001";
  stamp = { capture_id: "capture-one", geometry_revision: 1 };
});
afterEach(async () => {
  await act(async () => root.unmount());
  dom.window.close();
});
test("stale geometry is rejected once per stream, persists across frame updates and clears after reconnect", async () => {
  await act(async () => root.render(createElement(Harness)));
  await act(async () => lease.acquire());
  const request = sent.find((m) => m.type === "control_acquire")!;
  await act(async () => {
    for (const fn of listeners)
      fn({
        event: "control_lease",
        agent_id: "pc",
        request_id: request.request_id,
        status: "denied",
        code: "capture_geometry_stale",
        error:
          "Displayed frame geometry changed; wait for the current frame before acquiring control.",
      });
  });
  expect(lease.token).toBeNull();
  expect(lease.reconnectRequired).toBe(true);
  expect(lease.error).toContain("geometry changed");
  await act(async () => lease.acquire());
  expect(sent.filter((m) => m.type === "control_acquire")).toHaveLength(1);
  stamp = { capture_id: "capture-two", geometry_revision: 2 };
  await act(async () => root.render(createElement(Harness)));
  expect(lease.error).toContain("geometry changed");
  await act(async () => lease.acquire());
  expect(sent.filter((m) => m.type === "control_acquire")).toHaveLength(1);
  session = "00000000-0000-4000-8000-000000000002";
  await act(async () => root.render(createElement(Harness)));
  expect(lease.error).toBe("");
  expect(lease.reconnectRequired).toBe(false);
  await act(async () => lease.acquire());
  expect(sent.filter((m) => m.type === "control_acquire")).toHaveLength(2);
});
const answer = async (reply: Record<string, unknown>) => {
  const request = sent.filter((m) => m.type === "control_acquire").at(-1)!;
  await act(async () => {
    for (const fn of listeners)
      fn({ event: "control_lease", agent_id: "pc", request_id: request.request_id, ...reply });
  });
};
const granted = (token: string) => ({
  status: "granted",
  lease_token: token,
  expires_in_ms: 15000,
});
const asked = () => sent.filter((m) => m.type === "control_acquire").length;
test("control comes back after an admin prompt, but not after letting go", async () => {
  await act(async () => root.render(createElement(Harness)));
  await act(async () => lease.acquire());
  await answer(granted("one"));
  expect(lease.token).toBe("one");
  // The screen switches: a new picture, and the server may still know only the old one.
  stamp = { capture_id: "capture-one", geometry_revision: 2 };
  await act(async () => root.render(createElement(Harness)));
  expect(lease.token).toBeNull();
  expect(lease.kept).toBe(true);
  expect(asked()).toBe(2);
  await answer({ status: "denied", code: "capture_geometry_stale", error: "stale" });
  expect(lease.error).toBe("");
  await act(async () => new Promise((resolve) => setTimeout(resolve, 600)));
  expect(asked()).toBe(3);
  await answer(granted("two"));
  expect(lease.token).toBe("two");
  await act(async () => window.dispatchEvent(new window.Event("blur")));
  expect(lease.token).toBe("two");
  await act(async () => lease.release());
  expect(lease.kept).toBe(false);
  stamp = { capture_id: "capture-one", geometry_revision: 3 };
  await act(async () => root.render(createElement(Harness)));
  expect(asked()).toBe(3);
});
test("input that arrives after a reconnect does not end control, a withdrawn permission does", async () => {
  await act(async () => root.render(createElement(Harness)));
  await act(async () => lease.acquire());
  await answer(granted("one"));
  await act(async () => void expect(lease.refused("control_lease_mismatch")).toBe(true));
  expect(lease.token).toBeNull();
  expect(lease.kept).toBe(true);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 600)));
  await answer(granted("two"));
  expect(lease.token).toBe("two");
  await act(async () => void expect(lease.refused("module_not_authorized")).toBe(false));
  expect(lease.kept).toBe(false);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 600)));
  expect(asked()).toBe(2);
});
test("control taken by somebody else is not fought over", async () => {
  await act(async () => root.render(createElement(Harness)));
  await act(async () => lease.acquire());
  await answer(granted("one"));
  stamp = { capture_id: "capture-one", geometry_revision: 2 };
  await act(async () => root.render(createElement(Harness)));
  await answer({
    status: "denied",
    code: "control_conflict",
    error: "Another viewer has control.",
  });
  expect(lease.error).toBe("Another viewer has control.");
  await act(async () => new Promise((resolve) => setTimeout(resolve, 600)));
  expect(asked()).toBe(2);
});
test("status feedback keeps one stable slot and reconnect is an explicit action", async () => {
  let reconnects = 0;
  const onReconnect = () => reconnects++;
  await act(async () =>
    root.render(createElement(RemoteStatus, { error: "", note: "Viewing", onReconnect })),
  );
  const slot = container.querySelector(".remote-status-slot");
  await act(async () =>
    root.render(
      createElement(RemoteStatus, {
        error: "Displayed frame geometry changed",
        note: "",
        onReconnect,
      }),
    ),
  );
  expect(container.querySelector(".remote-status-slot")).toBe(slot);
  expect(container.querySelectorAll('[role="status"]')).toHaveLength(1);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.textContent).toContain("Screen changed");
  await act(async () => {
    (container.querySelector(".remote-status-reconnect") as HTMLButtonElement).click();
  });
  expect(reconnects).toBe(1);
  await act(async () =>
    root.render(
      createElement(RemoteStatus, {
        error: "Displayed frame geometry changed",
        note: "",
        onReconnect,
      }),
    ),
  );
  expect(container.querySelector(".remote-status-slot")).toBe(slot);
});
