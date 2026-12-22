/** Shared helpers for retention day fields (server: null = unlimited global, or inherit on agent). */

type RetentionFieldMode = "global" | "agent";

const MAX_DAYS = 36500;

const INVALID: Record<RetentionFieldMode, string> = {
  global: `Enter 1 to ${MAX_DAYS} days, or leave it empty to keep data forever.`,
  agent: `Enter 1 to ${MAX_DAYS} days, 0 for forever, or leave it empty for the default.`,
};

/** A device's own limit as text; no limit of its own is an empty box, 0 keeps data forever. */
export function daysToField(days: number | null | undefined): string {
  return days == null ? "" : String(days);
}

export function parseRetentionField(
  s: string,
  mode: RetentionFieldMode = "global",
): {
  value: number | null;
  error: string | null;
} {
  try {
    return { value: fieldToDays(s, mode), error: null };
  } catch (e) {
    return { value: null, error: e instanceof Error ? e.message : String(e) };
  }
}

/**
 * Global: blank or 0 → unlimited (null API). Agent: blank → inherit (null), 0 → unlimited override (0 API).
 */
export function fieldToDays(s: string, mode: RetentionFieldMode = "global"): number | null {
  const t = s.trim();
  if (!t) return null;
  const n = /^\d+$/.test(t) ? parseInt(t, 10) : NaN;
  if (n === 0) return mode === "global" ? null : 0;
  if (n >= 1 && n <= MAX_DAYS) return n;
  throw new Error(INVALID[mode]);
}

/** Placeholder for an inheriting (blank) agent field. */
export function retentionDefaultPlaceholder(globalDays: number | null | undefined): string {
  if (!globalDays) return "Default: forever";
  return globalDays === 1 ? "Default: 1 day" : `Default: ${globalDays} days`;
}
