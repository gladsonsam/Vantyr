/** Pure helpers for the Analytics tab: category labels, durations and the summary figures. */

export type CategoryOption = { value: string; label: string };
export type CustomGroup = {
  id: number;
  key: string;
  label: string;
  hidden: boolean;
  ut1_keys: string[];
};

export function humanizeCategoryKey(key: string): string {
  const raw = (key || "").trim();
  if (!raw) return "—";
  // Title Case words; split on underscores/dashes.
  return raw
    .replace(/[_-]+/g, " ")
    .split(" ")
    .filter(Boolean)
    .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
    .join(" ");
}

export function msToHuman(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m`;
  return `${sec}s`;
}

export function stripWww(hostname: string): string {
  const h = (hostname || "").trim();
  if (!h) return "";
  return h.toLowerCase().startsWith("www.") ? h.slice(4) : h;
}

/**
 * One row per website. The server groups by exact address and by category, so a site comes back once
 * more for "www." and again for the time before it was given a category.
 */
export function mergeSites<
  T extends {
    hostname: string;
    category_key: string | null;
    time_ms: number;
    visit_count: number;
    last_ts: string;
  },
>(rows: T[]): T[] {
  const uncategorized = (row: T) => !row.category_key || row.category_key === "uncategorized";
  const sites = new Map<string, T>();
  for (const row of rows) {
    const hostname = stripWww(row.hostname).toLowerCase().replace(/\.$/, "");
    const same = sites.get(hostname);
    if (!same) {
      sites.set(hostname, { ...row, hostname });
      continue;
    }
    // The category it has now names it, not the "uncategorized" it started with.
    const [older, newer] = same.last_ts < row.last_ts ? [same, row] : [row, same];
    sites.set(hostname, {
      ...(uncategorized(newer) ? older : newer),
      hostname,
      time_ms: (Number(same.time_ms) || 0) + (Number(row.time_ms) || 0),
      visit_count: (Number(same.visit_count) || 0) + (Number(row.visit_count) || 0),
      last_ts: newer.last_ts,
    });
  }
  return [...sites.values()].sort((a, b) => b.time_ms - a.time_ms);
}

/** Enabled UT1 categories as sorted select options. */
export function toCategoryOptions(res: {
  categories: { key: string; label?: string; enabled: boolean }[];
}): CategoryOption[] {
  return (res.categories ?? [])
    .filter((c) => c.enabled)
    .map((c) => ({
      value: c.key,
      label: c.label?.trim() ? (c.label as string) : humanizeCategoryKey(c.key),
    }))
    .sort((a, b) => a.label.localeCompare(b.label));
}

/** Visible custom category groups, sorted by label. */
export function toCustomGroups(res: {
  rows: { id: number; key: string; label_en: string; hidden: boolean; ut1_keys: string[] }[];
}): CustomGroup[] {
  return (res.rows ?? [])
    .filter((r) => !r.hidden)
    .map((r) => ({
      id: r.id,
      key: r.key,
      label: r.label_en,
      hidden: r.hidden,
      ut1_keys: Array.isArray(r.ut1_keys) ? r.ut1_keys : [],
    }))
    .sort((a, b) => a.label.localeCompare(b.label));
}

export interface CategoryRow {
  category_key: string;
  category_label: string;
  time_ms: number;
  visit_count?: number;
  last_ts?: string | number;
}
export interface SiteRow {
  hostname: string;
  time_ms: number;
  visit_count: number;
}
export interface SessionRow {
  duration_ms: number;
}

export interface AnalyticsSummary {
  totalMs: number;
  visitCount: number;
  topSite: { hostname: string; timeMs: number } | null;
}

/**
 * The headline figures: total browsing time, visit count and the leading site. The total is never
 * smaller than the category times it sits above (the session feed can lag or be capped).
 */
export function summarizeAnalytics(
  categories: CategoryRow[],
  sites: SiteRow[],
  sessions: SessionRow[],
): AnalyticsSummary {
  const sessionMs = sessions.reduce((acc, r) => acc + (Number(r.duration_ms) || 0), 0);
  const categoryMs = categories.reduce((acc, r) => acc + (Number(r.time_ms) || 0), 0);
  const visitCount = sites.reduce((acc, r) => acc + (Number(r.visit_count) || 0), 0);

  const site = sites[0];
  const topSite =
    !site || !(site.hostname || "").trim()
      ? null
      : { hostname: stripWww(site.hostname), timeMs: Number(site.time_ms) || 0 };

  return { totalMs: Math.max(sessionMs, categoryMs), visitCount, topSite };
}

/**
 * Best available visit count. Both feeds are capped, and the site feed narrows
 * when filtered. Never report fewer visits than either returned summary proves.
 */
export function totalVisits(categories: CategoryRow[], sites: SiteRow[]): number {
  const byCategory = categories.reduce((acc, r) => acc + (Number(r.visit_count) || 0), 0);
  const bySite = sites.reduce((acc, r) => acc + (Number(r.visit_count) || 0), 0);
  return Math.max(byCategory, bySite);
}

/** A category's slice of the browsing total, for the share bar and its legend. */
export interface CategorySlice {
  key: string;
  label: string;
  timeMs: number;
  visits: number;
  lastTs?: string | number;
  /** 0..1 of `totalMs`. */
  share: number;
}

/**
 * Categories as shares of `totalMs` (largest first). `otherMs` is time the category rows do not
 * account for (the feed can be capped), so the bar never claims more than it knows.
 */
export function categorySlices(
  categories: CategoryRow[],
  totalMs: number,
): { slices: CategorySlice[]; otherMs: number } {
  const slices = categories
    .map((r) => ({
      key: (r.category_key || "").trim(),
      label: r.category_label || r.category_key || "—",
      timeMs: Number(r.time_ms) || 0,
      visits: Number(r.visit_count) || 0,
      lastTs: r.last_ts,
      share: 0,
    }))
    .filter((c) => c.timeMs > 0)
    .sort((a, b) => b.timeMs - a.timeMs);
  const denominator = Math.max(
    totalMs,
    slices.reduce((acc, c) => acc + c.timeMs, 0),
  );
  if (denominator <= 0) return { slices: [], otherMs: 0 };
  for (const slice of slices) slice.share = slice.timeMs / denominator;
  const covered = slices.reduce((acc, c) => acc + c.timeMs, 0);
  return { slices, otherMs: Math.max(0, denominator - covered) };
}

/** "42%", or "<1%" for a sliver that would otherwise read as zero. */
export function formatShare(share: number): string {
  if (!(share > 0)) return "0%";
  const pct = share * 100;
  return pct < 1 ? "<1%" : `${Math.round(pct)}%`;
}
