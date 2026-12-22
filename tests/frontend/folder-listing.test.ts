import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";

type Listener = (value: never) => void;
const events = new Set<Listener>();
const statuses = new Set<Listener>();
const channel = (listeners: Set<Listener>) => (listener: Listener) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};
const bus = { subscribe: channel(events), subscribeStatus: channel(statuses) };
mock.module(
  new URL("../../frontend/src/app/providers/useWsEvent.ts", import.meta.url).pathname,
  () => ({
    useWsBus: () => bus,
    useWsEvent: (types: string[], handler: (event: { event: string }) => void) => {
      const { useEffect } = require("react");
      useEffect(() =>
        bus.subscribe(((event: { event: string }) => {
          if (types.includes(event.event)) handler(event);
        }) as Listener),
      );
    },
  }),
);
const { useFolderListing } = await import("../../frontend/src/features/files/useFolderListing");

let root: Root;
let dom: JSDOM;
let agentId = "";
let online = true;
let folder: ReturnType<typeof useFolderListing>;
const sent: { cmd: { type: string; path?: string } }[] = [];
const send = (message: unknown) => sent.push(message as (typeof sent)[number]);
const paths = () => sent.map(({ cmd }) => cmd.path);

function Harness() {
  folder = useFolderListing({ agentId, sendWsMessage: send, enabled: online });
  return null;
}
const render = () => act(async () => root.render(createElement(Harness, { key: agentId })));
const emit = (listeners: Set<Listener>, value: unknown) =>
  act(async () => {
    for (const listener of [...listeners]) listener(value as never);
  });
const reply = (path: string, ...names: string[]) =>
  emit(events, {
    event: "dir_list",
    agent_id: agentId,
    data: { path, items: names.map((name) => ({ name, is_dir: true, size: 0 })) },
  });

let count = 0;
beforeEach(() => {
  dom = new JSDOM('<div id="app"></div>', { url: "http://localhost" });
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    IS_REACT_ACT_ENVIRONMENT: true,
  });
  root = createRoot(dom.window.document.getElementById("app")!);
  sent.length = 0;
  online = true;
  agentId = `pc-${++count}`;
});
afterEach(async () => {
  await act(async () => root.unmount());
  dom.window.close();
});

test("the first folder is asked for once and shown from its first answer", async () => {
  await render();
  expect(folder.loading).toBe(true);
  await reply("C:\\Docs", "a");
  expect(paths()).toEqual([undefined]);
  expect(folder).toMatchObject({ path: "C:\\Docs", loading: false, error: null });
  expect(folder.items.map(({ name }) => name)).toEqual(["a"]);
});

test("a request lost while the connection was down is sent again once it is up", async () => {
  await render();
  await emit(statuses, "connected");
  expect(sent).toHaveLength(2);
  await reply("C:\\Docs", "a");
  await emit(statuses, "connected");
  expect(sent).toHaveLength(2);
});

test("a refusal ends the wait with the reason", async () => {
  await render();
  await emit(events, {
    event: "command_rejected",
    agent_id: agentId,
    cmd_type: "ListDir",
    error: "Files is turned off.",
  });
  expect(folder).toMatchObject({ loading: false, error: "Files is turned off." });
});

test("a folder fetched ahead of time opens at once without another request", async () => {
  await render();
  await reply("C:\\Docs", "sub");
  await act(async () => folder.prefetch("C:\\Docs\\sub"));
  await reply("C:\\Docs\\sub", "inside");
  expect(folder.path).toBe("C:\\Docs");
  await act(async () => folder.open("C:\\Docs\\sub"));
  expect(folder).toMatchObject({ path: "C:\\Docs\\sub", loading: false });
  expect(folder.items.map(({ name }) => name)).toEqual(["inside"]);
  expect(paths()).toEqual([undefined, "C:\\Docs\\sub"]);
});

test("nothing is asked of a device that is offline until it comes back", async () => {
  online = false;
  await render();
  expect(sent).toHaveLength(0);
  expect(folder.loading).toBe(false);
  online = true;
  await render();
  expect(sent).toHaveLength(1);
});
