import { describe, expect, test } from "bun:test";
import { groupEvents } from "../../frontend/src/features/network/activity/groupEvents";
import type { NetworkEvent } from "../../frontend/src/features/network/runtime/types";

const NOON = new Date(2026, 11, 20, 12, 0, 0).getTime();

/** A lookup `secondsAgo` before noon. */
function lookup(id: string, secondsAgo: number, patch: Partial<NetworkEvent> = {}): NetworkEvent {
  return {
    id,
    at: new Date(NOON - secondsAgo * 1000).toISOString(),
    source: "dns",
    deviceId: "tv",
    deviceLabel: "TV",
    personLabel: null,
    evidence: "observed",
    subject: "video.example",
    effect: "allow",
    decision: "allow",
    reason: "household_default_allow",
    revision: null,
    correlationId: null,
    observations: 1,
    ...patch,
  };
}

const shape = (events: NetworkEvent[]) =>
  groupEvents(events).map((group) => group.events.map((event) => event.id).join("+"));

describe("groupEvents", () => {
  test("puts repeats and A/AAAA pairs on one line", () => {
    const detail = (queryType: string) => ({ dns: { queryType } as NetworkEvent["dns"] });
    expect(
      shape([lookup("c", 1, detail("AAAA")), lookup("b", 1, detail("A")), lookup("a", 60)]),
    ).toEqual(["c+b+a"]);
  });

  test("keeps another device, name or result apart", () => {
    expect(
      shape([
        lookup("d", 1),
        lookup("c", 2, { deviceId: "phone" }),
        lookup("b", 3, { subject: "news.example" }),
        lookup("a", 4, { decision: "deny", effect: "deny" }),
      ]),
    ).toEqual(["d", "c", "b", "a"]);
  });

  test("pairs up names a page asked for at the same moment", () => {
    const other = { subject: "cdn.example" };
    expect(
      shape([lookup("d", 1, other), lookup("c", 1), lookup("b", 2, other), lookup("a", 2)]),
    ).toEqual(["d+b", "c+a"]);
  });

  test("does not reach across other lookups or long pauses", () => {
    expect(
      shape([lookup("c", 1), lookup("b", 20, { subject: "x.example" }), lookup("a", 40)]),
    ).toEqual(["c", "b", "a"]);
    expect(shape([lookup("b", 1), lookup("a", 3600)])).toEqual(["b", "a"]);
  });

  test("never merges lookups whose name was withheld", () => {
    expect(shape([lookup("b", 1, { subject: "" }), lookup("a", 2, { subject: "" })])).toEqual([
      "b",
      "a",
    ]);
  });

  test("new lookups on top leave the lines below as they were", () => {
    const loaded = [
      lookup("d", 10),
      lookup("c", 11, { subject: "cdn.example" }),
      lookup("b", 12),
      lookup("a", 100),
    ];
    const later = shape([lookup("f", 1, { deviceId: "phone" }), lookup("e", 8), ...loaded]);
    expect(shape(loaded)).toEqual(["d+b+a", "c"]);
    expect(later).toEqual(["f", "e+d+b+a", "c"]);
  });
});
