import { expect, test } from "bun:test";
import {
  ClipboardSync,
  pastedContent,
  type ClipboardContent,
} from "../../frontend/src/features/remote/lib/clipboardSync";
import type { ClipboardReply } from "../../frontend/src/api/endpoints/remote";

type Request = { action: string; text?: string; png?: string; after?: number };

/** A device whose clipboard changes are handed out one watch at a time. */
function device({ refuse = false } = {}) {
  const requests: Request[] = [];
  const local: ClipboardContent[] = [];
  const browser = { refuses: refuse };
  let answer: ((reply: ClipboardReply) => void) | null = null;
  let revision = 1;
  const stop = new AbortController();
  const sync = new ClipboardSync({
    exchange: async (request) => {
      requests.push(request);
      if (request.action === "write") return { ok: true, revision: ++revision };
      if ((request as Request).after === undefined) return { ok: true, revision };
      return new Promise((resolve) => (answer = resolve));
    },
    writeLocal: async (content) => {
      if (browser.refuses) throw new Error("not now");
      local.push(content);
    },
    wait: async () => {},
  });
  void sync.follow(stop.signal);
  const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
  return {
    sync,
    local,
    browser,
    writes: () => requests.filter((r) => r.action === "write").map((r) => r.text),
    async change(content: { text?: string; png?: string }, at = ++revision) {
      await settle();
      answer?.({ ok: true, revision: at, ...content });
      await settle();
    },
  };
}

test("what is copied there comes here, and pasting it back sends nothing", async () => {
  const d = device();
  await d.change({ text: "hello" });
  expect(d.local).toEqual([{ text: "hello" }]);
  await d.sync.send({ text: "hello" });
  expect(d.writes()).toEqual([]);
});

test("what is copied here goes there once, and does not come back", async () => {
  const d = device();
  await d.sync.send({ text: "mine" });
  await d.change({ text: "mine" }, 2);
  await d.sync.send({ text: "mine" });
  expect(d.writes()).toEqual(["mine"]);
  expect(d.local).toEqual([]);
  d.sync.localChanged();
  await d.sync.send({ text: "other" });
  expect(d.writes()).toEqual(["mine", "other"]);
});

test("a copy made by a button on this page is not missed", async () => {
  const d = device();
  await d.change({ text: "there\r\ntoo" });
  await d.sync.send({ text: "there\ntoo" });
  expect(d.writes()).toEqual([]);
  await d.sync.send({ text: "an address" });
  expect(d.writes()).toEqual(["an address"]);
});

test("a copy the browser refuses is tried again, and still counts as the newest", async () => {
  const d = device({ refuse: true });
  await d.change({ text: "there" });
  await d.sync.send({ text: "older, from here" });
  expect(d.writes()).toEqual([]);
  d.browser.refuses = false;
  await d.sync.retry();
  expect(d.local).toEqual([{ text: "there" }]);
});

test("the same words copied there again replace what is here", async () => {
  const d = device();
  await d.change({ text: "a" });
  d.sync.localChanged();
  await d.change({ text: "a" });
  expect(d.local).toEqual([{ text: "a" }, { text: "a" }]);
});

test("a password that stays there is what pasting means", async () => {
  const d = device();
  await d.change({});
  await d.sync.send({ text: "older, from here" });
  expect(d.writes()).toEqual([]);
  expect(d.local).toEqual([]);
});

test("a paste is text, a picture, or files", () => {
  const png = new File(["x"], "image.png", { type: "image/png" });
  const doc = new File(["x"], "report.pdf", { type: "application/pdf" });
  const data = (text: string, ...files: File[]) =>
    ({ getData: () => text, files }) as unknown as DataTransfer;
  expect(pastedContent(data("cells", png))).toEqual({
    kind: "content",
    content: { text: "cells" },
  });
  expect(pastedContent(data("", png))).toEqual({ kind: "content", content: { png } });
  expect(pastedContent(data("report.pdf", doc))).toEqual({ kind: "files", files: [doc] });
  expect(pastedContent(data(""))).toEqual({ kind: "content", content: null });
});
