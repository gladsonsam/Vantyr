// Session aggregator for timeline visualization
// Combines windows, URLs, and keystrokes into logical sessions

import { prettyAppLabel } from "@/lib/appNames";
import {
  absences,
  isAbsent,
  OFF_APP,
  subtractSpans,
  type Absence,
  type PresenceInput,
  type Span,
} from "./absence";

interface WindowEvent {
  id: number;
  window_title: string;
  exe_name: string;
  app_display?: string;
  timestamp: string;
  user?: string | null;
}

interface URLEvent {
  id: number;
  url: string;
  browser: string;
  timestamp: string;
  user?: string | null;
}

interface KeystrokeEvent {
  id: number;
  window_title: string;
  exe_name: string;
  app_display?: string;
  keys: string;
  timestamp: string;
  user?: string | null;
}

/** Alert rule firings shown on the activity timeline (screenshots load from the API by id). */
export interface SessionAlertEvent {
  id: number;
  rule_name: string;
  channel: string;
  snippet: string;
  created_at: string;
  has_screenshot: boolean;
  screenshot_requested: boolean;
}

export interface Session {
  id: string;
  /** Optional agent id (for UI helpers like app icon URLs). */
  agentId?: string;
  /** Best-effort logged-in user for this session (`DOMAIN\\user`). */
  user?: string | null;
  appName: string;
  appDisplayName: string;
  windowTitle: string;
  startTime: Date;
  endTime: Date;
  duration: number;
  keystrokeCount: number;
  urls: URLEvent[];
  keystrokes: KeystrokeEvent[];
  windows: WindowEvent[];
  hasKeystrokes: boolean;
  hasUrls: boolean;
  /** Fires attached by timestamp to this session (chronological within the card). */
  alertEvents?: SessionAlertEvent[];
}

interface AggregateSessionsOptions {
  windows: WindowEvent[];
  urls: URLEvent[];
  keystrokes: KeystrokeEvent[];
  /** The agent's idle and active reports. */
  activity?: PresenceInput["activity"];
  connections?: PresenceInput["connections"];
  /** Whether the device is connected now, when known. */
  online?: boolean;
  lastDisconnectedAt?: number | null;
  now?: number;
}

function normalizeSpace(s: string | undefined | null): string {
  return (s ?? "").replace(/\s+/g, " ").trim();
}

function isBlankWindowEvent(w: WindowEvent): boolean {
  return (
    normalizeSpace(w.exe_name) === "" &&
    normalizeSpace(w.window_title) === "" &&
    normalizeSpace(w.app_display) === ""
  );
}

function isGenericWindowsOsName(name: string): boolean {
  const n = normalizeSpace(name).toLowerCase();
  return (
    n === "microsoft windows operating system" ||
    n === "microsoft® windows® operating system" ||
    n.includes("windows operating system")
  );
}

function lastTitleSegment(title: string): string {
  // Common pattern: "something - AppName"
  const t = normalizeSpace(title);
  const idx = t.lastIndexOf(" - ");
  if (idx >= 0) return t.slice(idx + 3).trim();
  return t;
}

function deriveAppDisplayName(window: WindowEvent): string {
  const exe = normalizeSpace(window.exe_name).toLowerCase();
  const title = normalizeSpace(window.window_title);
  const titleTail = lastTitleSegment(title);
  const meta = normalizeSpace(window.app_display);

  // Windows lock screen host process.
  if (exe === "lockapp" || exe === "lockapp.exe") {
    return "Lock screen";
  }

  // Microsoft Office: normalize corrupt/concatenated "Microsoft OfficeWINWORD. EXE" style labels
  // and prefer friendly names like "Microsoft Word".
  {
    const officePretty = prettyAppLabel({
      exeName: window.exe_name,
      appDisplay: window.app_display,
    });
    if (officePretty && officePretty !== meta && officePretty !== window.exe_name)
      return officePretty;
  }

  // UWP/packaged apps often run under a host process like ApplicationFrameHost.
  // In that case the window title is the "real" app name (e.g. "Calculator").
  if (exe === "applicationframehost.exe") {
    if (titleTail) return titleTail;
    if (title) return title;
  }

  // Explorer's version metadata is frequently generic; the UI should call it File Explorer.
  if (exe === "explorer.exe") {
    if (titleTail.toLowerCase() === "file explorer") return "File Explorer";
    if (title.toLowerCase().includes("file explorer")) return "File Explorer";
    if (meta && !isGenericWindowsOsName(meta)) return meta;
    return "File Explorer";
  }

  // If metadata is a generic OS name, prefer the (often meaningful) window title.
  if (meta && isGenericWindowsOsName(meta)) {
    if (titleTail) return titleTail;
    if (title) return title;
    return window.exe_name;
  }

  return meta || window.exe_name;
}

/**
 * Known browser executable names (lower-case).
 * URLs captured by the agent should only ever be attributed to one of these.
 */
const BROWSER_EXES = new Set([
  "chrome.exe",
  "chromium.exe",
  "firefox.exe",
  "msedge.exe",
  "helium.exe",
  "brave.exe",
  "opera.exe",
  "vivaldi.exe",
  "iexplore.exe",
  "waterfox.exe",
  "librewolf.exe",
  "thorium.exe",
  "arc.exe",
  "safari.exe",
  "min.exe",
]);

function isBrowser(appName: string): boolean {
  return BROWSER_EXES.has(appName.toLowerCase());
}

function isTaskSwitchingNoiseEvent(win: WindowEvent): boolean {
  const exe = normalizeSpace(win.exe_name).toLowerCase();
  const title = normalizeSpace(win.window_title).toLowerCase();
  if (exe !== "explorer.exe") return false;
  // The OS task switcher/task view surfaces as an Explorer foreground window.
  // Treat it as UI noise; users generally don't want it as an activity.
  return (
    title === "task switching" ||
    title === "task view" ||
    title === "snap assist" ||
    title.includes("task switching") ||
    title.includes("task view") ||
    title.includes("snap assist")
  );
}

/** The session nearest in time to `at`, and how far away it is (0 inside it). */
function nearestSession(sessions: Session[], at: number): { session: Session; distance: number } {
  let nearest = { session: sessions[0], distance: Infinity };
  for (const session of sessions) {
    const start = session.startTime.getTime();
    const end = session.endTime.getTime();
    const distance = at < start ? start - at : at > end ? at - end : 0;
    if (distance < nearest.distance) nearest = { session, distance };
  }
  return nearest;
}

/** Each page goes to the browser session it was opened in, or the one nearest in time. */
function attachUrls(sessions: Session[], urls: URLEvent[]): void {
  const browsers = sessions.filter((s) => isBrowser(s.appName));
  if (browsers.length === 0) return;
  for (const url of urls)
    nearestSession(browsers, Date.parse(url.timestamp)).session.urls.push(url);
  for (const s of browsers) s.hasUrls = s.urls.length > 0;
}

/** Typed text arrives in batches, so a batch may be stamped just after its app was left. */
const LATE_KEYS_MS = 5 * 60_000;

function attachKeystrokes(sessions: Session[], keystrokes: KeystrokeEvent[]): void {
  const byApp = new Map<string, Session[]>();
  for (const s of sessions) {
    const same = byApp.get(s.appName);
    if (same) same.push(s);
    else byApp.set(s.appName, [s]);
  }
  for (const batch of keystrokes) {
    const same = byApp.get(batch.exe_name);
    if (!same || !batch.keys.trim()) continue;
    const { session, distance } = nearestSession(same, Date.parse(batch.timestamp));
    if (distance > LATE_KEYS_MS) continue;
    session.keystrokes.push(batch);
    session.keystrokeCount += batch.keys.length;
    session.hasKeystrokes = true;
  }
}

const secondsBetween = (from: number, to: number) => Math.max(0, Math.floor((to - from) / 1000));

function emptySession(id: string, appName: string, span: Span): Session {
  return {
    id,
    user: null,
    appName,
    appDisplayName: "",
    windowTitle: "",
    startTime: new Date(span.from),
    endTime: new Date(span.to),
    duration: secondsBetween(span.from, span.to),
    keystrokeCount: 0,
    urls: [],
    keystrokes: [],
    windows: [],
    hasKeystrokes: false,
    hasUrls: false,
  };
}

/** Nothing in front for less than this is only the moment between two windows. */
const BLANK_MIN_MS = 30_000;

/** Each window with the time until the next one came to the front. */
function windowSpans(windows: WindowEvent[], now: number): { window: WindowEvent; span: Span }[] {
  const sorted = windows
    .filter((w) => !isTaskSwitchingNoiseEvent(w))
    .map((window) => ({ window, at: Date.parse(window.timestamp) }))
    .sort((a, b) => a.at - b.at);
  const focus = sorted.filter(({ window, at }, index) => {
    if (!isBlankWindowEvent(window)) return true;
    return (sorted[index + 1]?.at ?? now) - at >= BLANK_MIN_MS;
  });
  return focus
    .map(({ window, at }, index) => ({
      window,
      span: { from: at, to: Math.max(at, focus[index + 1]?.at ?? now) },
    }))
    .filter(({ window }) => !isBlankWindowEvent(window));
}

/**
 * The parts of a window's time that somebody was there. It is still in front when they come back
 * from being away, but not after the device was off: it reports its windows again when it connects.
 */
function usedSpans(span: Span, absent: Absence[]): Span[] {
  const off = absent.find((a) => a.app === OFF_APP && a.from >= span.from && a.from < span.to);
  const used = subtractSpans(off ? { from: span.from, to: off.from } : span, absent);
  return used.length > 0 ? used : [{ from: span.from, to: span.from }];
}

/**
 * What was in front, from the raw events. A device reports a window only when it changes, so a
 * window stays in use until the next one, or until the person leaves or the device goes off.
 */
export function aggregateSessions({
  windows,
  urls,
  keystrokes,
  activity = [],
  connections = [],
  online,
  lastDisconnectedAt,
  now = Date.now(),
}: AggregateSessionsOptions): Session[] {
  const focus = windowSpans(windows, now);
  if (focus.length === 0) return [];
  const absent = absences({
    events: [
      ...focus.map(({ span }) => span.from),
      ...urls.map((url) => Date.parse(url.timestamp)),
    ],
    keys: keystrokes.map((batch) => Date.parse(batch.timestamp)),
    activity,
    connections,
    online,
    lastDisconnectedAt,
    now,
  });

  const sessions: Session[] = [];
  for (const { window, span } of focus) {
    for (const part of usedSpans(span, absent)) {
      const last = sessions[sessions.length - 1];
      if (last?.appName === window.exe_name && last.endTime.getTime() === part.from) {
        last.endTime = new Date(part.to);
        last.duration = secondsBetween(last.startTime.getTime(), part.to);
        last.windowTitle = window.window_title;
        // Some executables host several apps (ApplicationFrameHost.exe), so follow the title.
        last.appDisplayName = deriveAppDisplayName(window);
        last.user ||= window.user ?? null;
        last.windows.push(window);
      } else {
        sessions.push({
          ...emptySession(`session-${window.id}-${part.from}`, window.exe_name, part),
          user: window.user ?? null,
          appDisplayName: deriveAppDisplayName(window),
          windowTitle: window.window_title,
          windows: [window],
        });
      }
    }
  }

  attachKeystrokes(sessions, keystrokes);
  attachUrls(sessions, urls);
  for (const session of sessions)
    session.user ||=
      session.keystrokes.find((k) => k.user)?.user ??
      session.urls.find((u) => u.user)?.user ??
      null;

  const first = focus[0].span.from;
  for (const { app, from, to } of absent) {
    if (to <= first) continue;
    const start = Math.max(from, first);
    sessions.push({
      ...emptySession(`${app === OFF_APP ? "off" : "idle"}-${start}`, app, { from: start, to }),
      appDisplayName: app === OFF_APP ? "Off" : "Away",
    });
  }
  return sessions.sort((a, b) => a.startTime.getTime() - b.startTime.getTime());
}

/** The part of each session inside `span`, so that a day only counts its own hours. */
export function clipSessions(sessions: Session[], span: Span): Session[] {
  return sessions.flatMap((session) => {
    const start = session.startTime.getTime();
    const end = session.endTime.getTime();
    if (start >= span.from && end <= span.to) return start < span.to ? [session] : [];
    const from = Math.max(start, span.from);
    const to = Math.min(end, span.to);
    if (to <= from) return [];
    // Whatever happened before midnight stays with the first part, and so on.
    const inside = (timestamp: string) => {
      const at = Date.parse(timestamp);
      return (at >= from || from === start) && (at < to || to === end);
    };
    const keystrokes = session.keystrokes.filter((k) => inside(k.timestamp));
    const urls = session.urls.filter((u) => inside(u.timestamp));
    const windows = session.windows.filter((w) => inside(w.timestamp));
    return [
      {
        ...session,
        id: from === start ? session.id : `${session.id}-from-${from}`,
        startTime: new Date(from),
        endTime: new Date(to),
        duration: secondsBetween(from, to),
        // The window already in front when this part began still names it.
        windows: windows.length > 0 ? windows : session.windows.slice(0, 1),
        keystrokes,
        keystrokeCount: keystrokes.reduce((sum, k) => sum + k.keys.length, 0),
        hasKeystrokes: keystrokes.length > 0,
        urls,
        hasUrls: urls.length > 0,
        alertEvents: session.alertEvents?.filter((e) => inside(e.created_at)),
      },
    ];
  });
}

/**
 * Map each alert event to the activity session whose time range best contains `created_at`.
 * Uses the same boundary rule as the timeline highlight: ties go to real activity over absence.
 */
export function attachAlertEventsToSessions(
  sessions: Session[],
  events: SessionAlertEvent[],
): Session[] {
  if (sessions.length === 0) return sessions;
  const withAlerts = sessions.map((s) => ({ ...s, alertEvents: [] as SessionAlertEvent[] }));
  if (events.length === 0) return withAlerts;

  for (const ev of events) {
    const targetMs = new Date(ev.created_at).getTime();
    if (isNaN(targetMs)) continue;

    let best = 0;
    let bestDist = Infinity;
    withAlerts.forEach((s, i) => {
      const start = s.startTime.getTime();
      const end = s.endTime.getTime();
      const dist = targetMs < start ? start - targetMs : targetMs > end ? targetMs - end : 0;
      const isIdle = isAbsent(s.appName);
      const bestIdle = isAbsent(withAlerts[best].appName);
      if (dist < bestDist) {
        bestDist = dist;
        best = i;
      } else if (dist === bestDist && bestIdle && !isIdle) {
        best = i;
      }
    });
    withAlerts[best].alertEvents.push(ev);
  }

  for (const s of withAlerts) {
    s.alertEvents.sort(
      (a, b) => new Date(a.created_at).getTime() - new Date(b.created_at).getTime(),
    );
  }
  return withAlerts;
}

export function formatDuration(seconds: number): string {
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  const remainingMinutes = minutes % 60;
  return `${hours}h ${remainingMinutes}m`;
}
