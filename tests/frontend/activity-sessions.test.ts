import { describe, expect, test } from "bun:test";
import {
  aggregateSessions,
  clipSessions,
} from "../../frontend/src/features/activity/sessionAggregator";
import { isAbsent } from "../../frontend/src/features/activity/absence";
import { computeDayStats } from "../../frontend/src/features/activity/dayStats";
import { prepareTimelineSessions } from "../../frontend/src/features/activity/sessionTimeline";

/** Local time on 3 December 2026; hours past 24 run into the next day. */
const at = (time: string) => {
  const [hour, minute, second = 0] = time.split(":").map(Number);
  return new Date(2026, 11, 3, hour, minute, second).getTime();
};
const iso = (time: string) => new Date(at(time)).toISOString();
let id = 0;
const win = (time: string, app: string, title = app) => ({
  id: ++id,
  window_title: title,
  exe_name: app,
  app_display: app,
  timestamp: iso(time),
});
const typed = (time: string, app: string, keys = "hello") => ({
  id: ++id,
  window_title: app,
  exe_name: app,
  keys,
  timestamp: iso(time),
});
const idle = (time: string) => ({ type: "afk", at: at(time) });
const back = (time: string) => ({ type: "active", at: at(time) });
const link = (from: string, to: string | null) => ({ from: at(from), to: to ? at(to) : null });

type Input = Parameters<typeof aggregateSessions>[0];
const run = (input: Partial<Input> & { until: string }) => {
  const { until, ...rest } = input;
  return aggregateSessions({ windows: [], urls: [], keystrokes: [], ...rest, now: at(until) });
};
/** "vlc 18:00-20:00" for each session, in order. */
const shape = (sessions: ReturnType<typeof run>) =>
  sessions.map((s) => {
    const time = (d: Date) => d.toTimeString().slice(0, 5);
    return `${isAbsent(s.appName) ? s.appDisplayName : s.appName} ${time(s.startTime)}-${time(s.endTime)}`;
  });

describe("time between window changes", () => {
  test("a long film with no window change is use, not absence", () => {
    expect(
      shape(
        run({
          windows: [win("18:00", "vlc"), win("20:00", "chrome")],
          connections: [link("17:00", null)],
          online: true,
          until: "20:30",
        }),
      ),
    ).toEqual(["vlc 18:00-20:00", "chrome 20:00-20:30"]);
  });

  test("works the same without any idle or connection data", () => {
    expect(
      shape(run({ windows: [win("18:00", "vlc"), win("20:00", "chrome")], until: "20:30" })),
    ).toEqual(["vlc 18:00-20:00", "chrome 20:00-20:30"]);
  });

  test("away runs from idle to active, and the same window goes on afterwards", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word"), win("11:00", "excel")],
          activity: [idle("09:30"), back("10:00")],
          connections: [link("08:00", null)],
          online: true,
          until: "11:10",
        }),
      ),
    ).toEqual(["word 09:00-09:30", "Away 09:30-10:00", "word 10:00-11:00", "excel 11:00-11:10"]);
  });

  test("still away now", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word")],
          activity: [idle("09:30")],
          connections: [link("08:00", null)],
          online: true,
          until: "12:00",
        }),
      ),
    ).toEqual(["word 09:00-09:30", "Away 09:30-12:00"]);
  });

  test("a range that starts while away begins with being away", () => {
    // The "idle" is older than what was loaded: only "active" is here.
    expect(
      shape(
        run({
          windows: [win("09:00", "word")],
          activity: [back("10:00")],
          online: true,
          until: "10:30",
        }),
      ),
    ).toEqual(["Away 09:00-10:00", "word 10:00-10:30"]);
  });

  test("typing ends an absence whose 'active' was lost", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word")],
          activity: [idle("09:30")],
          keystrokes: [typed("09:45", "word")],
          online: true,
          until: "10:00",
        }),
      ),
    ).toEqual(["word 09:00-09:30", "Away 09:30-09:45", "word 09:45-10:00"]);
  });

  test("nothing in front ends a window; the gap between two windows does not", () => {
    expect(
      shape(
        run({
          windows: [
            win("09:00", "word"),
            win("09:10", "", ""),
            win("09:30", "excel"),
            win("09:40", "", ""),
            win("09:40:01", "word"),
          ],
          online: true,
          until: "10:00",
        }),
      ),
    ).toEqual(["word 09:00-09:10", "excel 09:30-09:40", "word 09:40-10:00"]);
  });
});

describe("time without a connection", () => {
  test("is off, and the window before it does not go on", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word"), win("14:00", "word")],
          connections: [link("08:00", "10:00"), link("14:00", null)],
          online: true,
          until: "14:30",
        }),
      ),
    ).toEqual(["word 09:00-10:00", "Off 10:00-14:00", "word 14:00-14:30"]);
  });

  test("a short reconnect changes nothing", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word"), win("10:01", "word")],
          connections: [link("08:00", "10:00"), link("10:01", null)],
          online: true,
          until: "11:00",
        }),
      ),
    ).toEqual(["word 09:00-11:00"]);
  });

  test("a disconnect that was never recorded counts from the last thing heard", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word"), win("09:20", "excel"), win("14:00", "word")],
          connections: [link("08:00", null), link("14:00", null)],
          online: true,
          until: "14:10",
        }),
      ),
    ).toEqual(["word 09:00-09:20", "excel 09:20-09:20", "Off 09:20-14:00", "word 14:00-14:10"]);
  });

  test("sleep: the server only noticed when the device came back", () => {
    expect(
      shape(
        run({
          windows: [win("22:00", "word"), win("31:00", "chrome")],
          activity: [idle("22:30"), back("31:00:05")],
          connections: [link("20:00", "31:00"), link("31:00", null)],
          online: true,
          until: "31:10",
        }),
      ),
    ).toEqual(["word 22:00-22:30", "Away 22:30-07:00", "chrome 07:00-07:10"]);
  });

  test("off now", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word")],
          connections: [link("08:00", "10:00")],
          online: false,
          lastDisconnectedAt: at("10:00"),
          until: "12:00",
        }),
      ),
    ).toEqual(["word 09:00-10:00", "Off 10:00-12:00"]);
  });

  test("off now, known only from the device list", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word")],
          online: false,
          lastDisconnectedAt: at("10:00"),
          until: "12:00",
        }),
      ),
    ).toEqual(["word 09:00-10:00", "Off 10:00-12:00"]);
  });

  test("off wins over away while disconnected", () => {
    expect(
      shape(
        run({
          windows: [win("09:00", "word"), win("14:00", "word")],
          activity: [idle("09:30"), idle("14:20")],
          connections: [link("08:00", "10:00"), link("14:00", null)],
          online: true,
          until: "14:30",
        }),
      ),
    ).toEqual([
      "word 09:00-09:30",
      "Away 09:30-10:00",
      "Off 10:00-14:00",
      "word 14:00-14:20",
      "Away 14:20-14:30",
    ]);
  });

  test("a lid closed without a word: off since the last thing heard", () => {
    expect(
      shape(
        run({
          windows: [win("22:00", "word"), win("22:20", "excel"), win("31:00", "excel")],
          connections: [link("20:00", "31:00"), link("31:00", null)],
          online: true,
          until: "31:10",
        }),
      ),
    ).toEqual(["word 22:00-22:20", "excel 22:20-22:20", "Off 22:20-07:00", "excel 07:00-07:10"]);
  });
});

describe("totals", () => {
  test("a day counts its own hours of use, without away and off", () => {
    const sessions = run({
      windows: [win("23:00", "vlc"), win("25:00", "chrome")],
      activity: [idle("24:30"), back("24:45")],
      connections: [link("20:00", "26:00")],
      online: false,
      lastDisconnectedAt: at("26:00"),
      until: "30:00",
    });
    const day = (from: string, to: string) =>
      computeDayStats(clipSessions(sessions, { from: at(from), to: at(to) }));
    expect(day("0:00", "24:00").activeSecs).toBe(3600);
    const next = day("24:00", "48:00");
    expect(next.activeSecs).toBe((45 + 60) * 60);
    expect(next.apps.map((app) => [app.exe, app.secs / 60])).toEqual([
      ["chrome", 60],
      ["vlc", 45],
    ]);
  });

  test("the lock screen is not use", () => {
    const sessions = run({
      windows: [win("09:00", "word"), win("10:00", "LockApp.exe")],
      online: true,
      until: "12:00",
    });
    expect(computeDayStats(sessions).activeSecs).toBe(3600);
  });

  test("typed text counts once, in the session it belongs to", () => {
    const sessions = run({
      windows: [win("09:00", "word"), win("09:10", "excel"), win("09:20", "word")],
      keystrokes: [typed("09:05", "word", "abc"), typed("09:25", "word", "de")],
      online: true,
      until: "09:30",
    });
    expect(sessions.map((s) => s.keystrokeCount)).toEqual([3, 0, 2]);
    expect(computeDayStats(sessions).keystrokes).toBe(5);
  });
});

test("the list leaves out short absences and splits at midnight", () => {
  const sessions = run({
    windows: [win("23:00", "vlc")],
    activity: [idle("23:10"), back("23:12"), idle("23:30"), back("23:45")],
    online: true,
    until: "25:00",
  });
  expect(shape(prepareTimelineSessions(sessions))).toEqual([
    "vlc 00:00-01:00",
    "vlc 23:45-00:00",
    "Away 23:30-23:45",
    "vlc 23:00-23:30",
  ]);
});
