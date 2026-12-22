import { prettyAppLabel } from "@/lib/appNames";
import { IDLE_APP } from "./appColor";
import type { Session } from "./sessionAggregator";
import { isLockScreenApp, mergeAdjacentByApp } from "./sessionTimeline";

// Turns the raw stream of foreground windows into what someone actually did: the app they were in,
// for how long, and on what. Passing through a window for a second is not an activity.

const AWAY_MIN_SECS = 5 * 60;
const QUICK_MAX_SECS = 10;

/** Windows' own surfaces: the taskbar search, Start, notifications and the bare desktop. */
const SHELL_HOSTS = new Set([
  "searchhost.exe",
  "searchapp.exe",
  "startmenuexperiencehost.exe",
  "shellexperiencehost.exe",
  "textinputhost.exe",
  "shellhost.exe",
]);

export function appNameOf(session: Session): string {
  return prettyAppLabel({ exeName: session.appName, appDisplay: session.appDisplayName });
}

function isDesktop(session: Session): boolean {
  const title = session.windowTitle.trim().toLowerCase();
  return (
    session.appName.toLowerCase() === "explorer.exe" &&
    (title === "" || title === "program manager")
  );
}

function hasContent(session: Session): boolean {
  return (
    session.hasKeystrokes ||
    session.hasUrls ||
    Boolean(session.alertEvents && session.alertEvents.length)
  );
}

/** A window that was only passed through: no typing, page or alert, and gone in seconds. */
function isPassing(session: Session): boolean {
  if (hasContent(session)) return false;
  return (
    session.duration < QUICK_MAX_SECS ||
    SHELL_HOSTS.has(session.appName.toLowerCase()) ||
    isDesktop(session)
  );
}

/** "New tab - Google Chrome" says the app twice; the row already names it. */
export function tidyTitle(title: string | null | undefined, app: string): string {
  let text = (title ?? "").replace(/\s+/g, " ").trim();
  const names = [app, app.replace(/^(Microsoft|Google|Mozilla)\s+/i, "")];
  for (const name of names) {
    const suffix = new RegExp(`\\s+[-–—|]\\s+${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`, "i");
    text = text.replace(suffix, "");
  }
  const same = names.some((name) => name.toLowerCase() === text.toLowerCase());
  return same || /^program manager$/i.test(text) ? "" : text;
}

/** The window that was in front longest, which describes a session better than whichever came last. */
export function mainTitle(session: Session): string {
  const app = appNameOf(session);
  const windows = [...session.windows].sort(
    (a, b) => Date.parse(a.timestamp) - Date.parse(b.timestamp),
  );
  const time = new Map<string, number>();
  windows.forEach((window, index) => {
    const title = tidyTitle(window.window_title, app);
    if (!title) return;
    const next = windows[index + 1];
    const until = next ? Date.parse(next.timestamp) : session.endTime.getTime();
    time.set(title, (time.get(title) ?? 0) + Math.max(0, until - Date.parse(window.timestamp)));
  });
  let best = tidyTitle(session.windowTitle, app);
  let bestTime = -1;
  for (const [title, ms] of time) {
    if (ms <= bestTime) continue;
    best = title;
    bestTime = ms;
  }
  return best;
}

/** The day's activity for a summary: one entry per stretch in an app, newest first. */
export function activityBlocks(newestFirst: Session[]): Session[] {
  const active = newestFirst.filter((s) => s.appName !== IDLE_APP && !isLockScreenApp(s.appName));
  const settled = active.filter((s) => !isPassing(s));
  // A device that was only ever tapped awake still has something to show.
  return mergeAdjacentByApp(settled.length > 0 ? settled : active);
}

type Indexed = { session: Session; idx: number };
export type TimelineItem =
  | ({ kind: "session" } & Indexed)
  | ({ kind: "away" } & Indexed)
  | { kind: "quick"; id: string; items: Indexed[] };

/**
 * The full history, with its noise folded: windows that were only passed through collapse into one
 * line that opens, and only a real absence counts as being away. Nothing is left out.
 */
export function foldTimeline(items: Indexed[]): TimelineItem[] {
  const out: TimelineItem[] = [];
  for (const item of items) {
    const { session } = item;
    if (session.appName === IDLE_APP && !hasContent(session)) {
      if (session.duration >= AWAY_MIN_SECS) out.push({ kind: "away", ...item });
      continue;
    }
    if (!isPassing(session)) {
      out.push({ kind: "session", ...item });
      continue;
    }
    const last = out[out.length - 1];
    if (last?.kind === "quick") last.items.push(item);
    else out.push({ kind: "quick", id: session.id, items: [item] });
  }
  return out;
}
