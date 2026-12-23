import { describe, expect, test } from "bun:test";
import { ApiError } from "../../frontend/src/api";
import { mergeSites } from "../../frontend/src/features/agent-detail/lib/analytics";
import {
  logPollInterval,
  logProblem,
  logRetry,
} from "../../frontend/src/features/agent-detail/lib/logPolling";
import { mountAddsInfo } from "../../frontend/src/features/agent-detail/lib/specs";
import { isCurrentWindow } from "../../frontend/src/features/fleet/lib/liveStatus";
import { DEFAULT_FLEET_SORT } from "../../frontend/src/features/fleet/lib/fleetSort";
import { toolbarControls } from "../../frontend/src/features/fleet/lib/toolbarControls";
import { internetBlocker } from "../../frontend/src/features/remote/lib/blocking";
import { screenUnchangedSince } from "../../frontend/src/features/remote/lib/screenAge";
import type { InternetBlockRule } from "../../frontend/src/api/types";

test("a drive's mount point shows only when it is not the drive itself", () => {
  for (const name of ["C:", "c:\\", "C:\\\\", " C:\\ ", "\\\\?\\C:\\", "C:/", "Local Disk (C:)"])
    expect(mountAddsInfo({ name, mount_point: "C:\\" })).toBe(false);
  expect(mountAddsInfo({ name: "Games", mount_point: "D:\\" })).toBe(true);
  expect(mountAddsInfo({ name: "/dev/sda1", mount_point: "/" })).toBe(true);
});

test("a website is one row, under the category it has now", () => {
  const site = (
    hostname: string,
    category_key: string | null,
    time_ms: number,
    last_ts: string,
  ) => ({
    hostname,
    category_key,
    time_ms,
    visit_count: 1,
    last_ts,
  });
  expect(
    mergeSites([
      site("crazygames.com", null, 1000, "2026-12-01"),
      site("www.crazygames.com", "games", 5000, "2026-12-02"),
      site("example.com", "news", 3000, "2026-12-02"),
    ]),
  ).toEqual([
    {
      hostname: "crazygames.com",
      category_key: "games",
      time_ms: 6000,
      visit_count: 2,
      last_ts: "2026-12-02",
    },
    {
      hostname: "example.com",
      category_key: "news",
      time_ms: 3000,
      visit_count: 1,
      last_ts: "2026-12-02",
    },
  ]);
});

test("a window from before the device connected is not what is open now", () => {
  const connected = "2026-12-03T12:00:00Z";
  expect(isCurrentWindow("2026-12-03T09:00:00Z", connected)).toBe(false);
  expect(isCurrentWindow("2026-12-03T12:00:05Z", connected)).toBe(true);
  expect(isCurrentWindow("2026-12-03T11:59:30Z", connected)).toBe(true);
  expect(isCurrentWindow("2026-12-03T09:00:00Z", null)).toBe(true);
});

describe("device log problems", () => {
  const nobody = new ApiError("x", 409, { error: "x", code: "nobody_signed_in" });
  const timeout = new ApiError("x", 504, { error: "x", code: "timeout" });
  test("say what is wrong in words", () => {
    expect(logProblem(nobody).title).toContain("Nobody is signed in on this PC");
    expect(logProblem(timeout)).toEqual({ title: "The PC didn’t answer." });
    expect(logProblem(new ApiError("no such log", 400))).toEqual({
      title: "Couldn’t load the log",
      detail: "no such log",
    });
  });
  test("stop the polling", () => {
    expect(logPollInterval(true, nobody)).toBe(false);
    expect(logPollInterval(true, timeout)).toBe(false);
    expect(logRetry(0, nobody)).toBe(false);
    expect(logRetry(1, timeout)).toBe(false);
    expect(logPollInterval(true, null)).toBeGreaterThan(0);
  });
});

test("an unchanged screen says since when", () => {
  const now = new Date(2026, 11, 3, 10, 50).getTime();
  const taken = (minutes: number) => new Date(now - minutes * 60_000).toISOString();
  expect(screenUnchangedSince(taken(0.5), now)).toBeNull();
  expect(screenUnchangedSince(null, now)).toBeNull();
  expect(screenUnchangedSince(taken(4), now)).toContain("10:46");
});

test("names the rule that keeps a device offline", () => {
  const rule = (patch: Partial<InternetBlockRule>): InternetBlockRule => ({
    id: 1,
    name: "Rule",
    enabled: true,
    created_at: "",
    scopes: [{ kind: "all" }],
    schedules: [],
    ...patch,
  });
  const rules = [
    rule({ id: 1, enabled: false }),
    rule({ id: 2, schedules: [{ day_of_week: 1, start_minute: 0, end_minute: 60 }] }),
    rule({ id: 3, name: "Other group", scopes: [{ kind: "group", group_id: "g2" }] }),
    rule({ id: 4, name: "School", scopes: [{ kind: "group", group_id: "g1" }] }),
    rule({ id: 5, name: "" }),
  ];
  const groups = [{ id: "g1", name: "Kids" }];
  expect(internetBlocker("group", rules, groups)).toEqual({
    rule: "“School”",
    appliesTo: "everything in Kids",
    to: "/rules?tab=internet-access&rule=4",
  });
  expect(internetBlocker("all", rules, groups)).toMatchObject({
    rule: "“Internet block”",
    to: "/rules?tab=internet-access&rule=5",
  });
  expect(internetBlocker("all", [], []).to).toBe("/rules?tab=internet-access");
});

test("list controls appear when they help or are in use", () => {
  const view = {
    search: "",
    status: "all" as const,
    view: "grid" as const,
    sort: DEFAULT_FLEET_SORT,
    favoritesOnly: false,
  };
  const few = { all: 3, active: 3, afk: 0, offline: 0 };
  expect(Object.values(toolbarControls(view, few)).some(Boolean)).toBe(false);
  expect(toolbarControls(view, { ...few, active: 2, offline: 1 })).toMatchObject({
    status: true,
    sort: false,
  });
  expect(toolbarControls({ ...view, view: "table", favoritesOnly: true }, few)).toMatchObject({
    view: true,
    favorites: true,
  });
  expect(toolbarControls(view, { all: 20, active: 20, afk: 0, offline: 0 })).toMatchObject({
    sort: true,
    view: true,
    status: false,
  });
});
