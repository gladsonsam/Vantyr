import { contextFiltersActive, parseRecallFilters } from "./recallContext";
import type { RecallContextFilters } from "@/api/types";
import { buildApiUrl } from "@/api/serverSettings";

export type SavedSearch = {
  query: string;
  scope: "retained" | "range";
  sort: "ranked" | "newest";
  from?: string;
  to?: string;
  monitor: number | null;
  filters?: RecallContextFilters;
};
/** Additive saved-search schema; old searches restore OCR/all-context defaults. */
export function parseSavedSearch(raw: unknown): SavedSearch | null {
  try {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const s = raw as Partial<SavedSearch>;
    if (
      typeof s.query !== "string" ||
      new TextEncoder().encode(s.query).length > 4096 ||
      !["range", "retained"].includes(s.scope ?? "") ||
      !["ranked", "newest"].includes(s.sort ?? "") ||
      !(
        s.monitor == null ||
        (Number.isSafeInteger(s.monitor) && s.monitor >= 0 && s.monitor < 64)
      ) ||
      (s.scope === "range" &&
        !(
          typeof s.from === "string" &&
          typeof s.to === "string" &&
          Number.isFinite(Date.parse(s.from)) &&
          Number.isFinite(Date.parse(s.to)) &&
          Date.parse(s.from) < Date.parse(s.to)
        ))
    )
      return null;
    const filters = parseRecallFilters(s.filters),
      query = s.query.trim();
    if (!query && (!contextFiltersActive(filters) || s.sort !== "newest")) return null;
    return {
      query,
      scope: s.scope!,
      sort: s.sort!,
      monitor: s.monitor ?? null,
      ...(s.scope === "range" ? { from: s.from, to: s.to } : {}),
      filters,
    };
  } catch {
    return null;
  }
}
export type Bookmark = {
  id: string;
  at: string;
  monitor: number | null;
  note: string;
  frameId: number;
};
function preferenceScope(userId: string, agentId: string): string {
  return JSON.stringify([new URL(buildApiUrl("/"), location.origin).href, userId, agentId]);
}
export function preferenceKey(userId: string, agentId: string): string {
  return `vantyr.recall:${preferenceScope(userId, agentId)}`;
}

/** Sections stored under one scope key (`<scope key>:<section>`). */
const PREFERENCE_SECTIONS = ["searches", "bookmarks"] as const;
const RENAMED_PREFIX = "vantyr-recall-v1:";
/** Scopes whose move has been attempted in this page session, whatever the outcome. */
const settledScopes = new Set<string>();
const settledListeners = new Set<() => void>();
export function subscribeRecallMigration(listener: () => void): () => void {
  settledListeners.add(listener);
  return () => {
    settledListeners.delete(listener);
  };
}
export function isRecallMigrationSettled(userId: string, agentId: string): boolean {
  return settledScopes.has(preferenceScope(userId, agentId));
}

/**
 * One-time copy of this scope's saved searches and bookmarks (including bookmark notes) from the
 * previous `vantyr-recall-v1:` key to the current `vantyr.recall:` key. `useRecallPreferenceKey` runs it
 * from an effect and only then hands the current key to readers, which never look at the previous key.
 *
 * This is a copy, not a move: the previous entries are never removed, so they remain as recovery data
 * (localStorage has no atomic compare-and-delete, and deleting could drop a newer write from another tab).
 * Per section: nothing under the previous key means nothing to do; if the current key already holds a
 * value it is never overwritten (current data wins and the previous entry is left as is); otherwise the
 * previous value is copied. A failed read-back or a storage exception changes nothing further and does
 * not delete anything, including a destination another tab may have written.
 *
 * The attempt is "settled" however it ends, so a blocked or full storage never withholds the key and
 * disables Recall; an unfinished scope is simply retried on the next page load. Entries under other
 * scopes are left for when those scopes are opened.
 *
 * Cross-tab limits: two tabs opening the same scope can both copy the same previous value; the second
 * finds a current value and does nothing. A tab still running an older build can write the previous key
 * after the copy; that data stays under the previous key as a recovery copy and is not read again.
 * Bookmarks or searches saved in another tab between this copy's check and write are not guarded by any
 * lock; a concurrent write to the current key can be overwritten by the copy in that narrow window.
 */
export function migrateRecallPreferences(userId: string, agentId: string): void {
  const scope = preferenceScope(userId, agentId);
  if (settledScopes.has(scope)) return;
  try {
    for (const section of PREFERENCE_SECTIONS) {
      const previous = localStorage.getItem(`${RENAMED_PREFIX}${scope}:${section}`);
      if (previous === null) continue;
      const to = `vantyr.recall:${scope}:${section}`;
      if (localStorage.getItem(to) === null) localStorage.setItem(to, previous);
    }
  } catch {
    // Storage is blocked or full: nothing was removed and the next page load retries.
  }
  settledScopes.add(scope);
  for (const listener of settledListeners) listener();
}
export function readItems<T>(key: string): T[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(value) ? (value.slice(0, 100) as T[]) : [];
  } catch {
    return [];
  }
}
export function writeItems<T>(key: string, items: T[]): boolean {
  try {
    localStorage.setItem(key, JSON.stringify(items.slice(0, 100)));
    return true;
  } catch {
    return false;
  }
}

/** Resolve a wall clock in an IANA zone. Reject DST gaps and ambiguous repeated times. */
export function deviceTime(value: string, timezone: string | null): number | null {
  if (!timezone || !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2})?$/.test(value)) return null;
  const normalized = value.length === 16 ? `${value}:00` : value;
  const target = Date.parse(`${normalized}Z`);
  if (!Number.isFinite(target) || new Date(target).toISOString().slice(0, 19) !== normalized)
    return null;
  try {
    const fmt = new Intl.DateTimeFormat("en-CA", {
      timeZone: timezone,
      hourCycle: "h23",
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
    const wall = (ms: number) => {
      const p = Object.fromEntries(fmt.formatToParts(ms).map((p) => [p.type, p.value]));
      return Date.parse(`${p.year}-${p.month}-${p.day}T${p.hour}:${p.minute}:${p.second}Z`);
    };
    const offsets = new Set(
      [-86400000, 0, 86400000].map((delta) => wall(target + delta) - (target + delta)),
    );
    const matches = [...offsets]
      .map((offset) => target - offset)
      .filter((ms) => wall(ms) === target);
    return matches.length === 1 ? matches[0] : null;
  } catch {
    return null;
  }
}
