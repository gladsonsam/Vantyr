import type { ProxyObservation } from "@/features/network/runtime/types";

/**
 * The worker's fixed decision codes as plain sentences. Unknown codes are shown as a generic line, never
 * guessed: the code is the worker's, and the server only checks it against this list.
 */
const REASONS: Record<string, string> = {
  household_mismatch: "Outside this home",
  stale_policy_fail_closed: "Settings need updating",
  safety_baseline_deny: "Blocked by a built-in safety rule",
  exception_allow: "Allowed by a temporary exception",
  exception_deny: "Blocked by a temporary exception",
  verified_person_allow: "Allowed by the signed-in person’s rule",
  verified_person_deny: "Blocked by the signed-in person’s rule",
  device_profile_allow: "Allowed by the device’s rules",
  device_profile_deny: "Blocked by the device’s rules",
  household_default_allow: "Home settings",
  household_default_deny: "Home settings",
  filter_list: "Selected block list",
  blocked_service: "Blocked service",
  invalid_host: "Invalid address",
};

export function proxyReasonText(code: string, sourceId?: string): string {
  if (code === "blocked_service" && sourceId === "custom-domains") return "Custom domain rule";
  if (code === "filter_list") {
    // List purpose, not a verified classification of the page's content.
    if (sourceId === "hagezi-nsfw") return "Adult content list";
    if (sourceId === "hagezi-gambling-mini") return "Gambling list";
    if (sourceId === "hagezi-light") return "Ads & trackers list";
  }
  return REASONS[code] ?? "A decision the gateway reported";
}

export const VISIBILITY_TEXT: Record<ProxyObservation["visibility"], string> = {
  inspected_https: "Inspected HTTPS",
  plain_http: "Plain HTTP",
  connect: "Connection only",
};

/** The history window choices. Under 30 days, because the server rejects a longer span. */
export const HISTORY_RANGES = [
  // Omits both bounds: the server defaults the start to its actual retention window and the end to its
  // own "now", so the client clock and network delay can never push the span past 30 days.
  { id: "all", label: "All retained", ms: null },
  { id: "24h", label: "Last 24 hours", ms: (24 * 3_600_000) as number | null },
  { id: "7d", label: "Last 7 days", ms: 7 * 86_400_000 },
  { id: "14d", label: "Last 14 days", ms: 14 * 86_400_000 },
] as const;

export type HistoryRangeId = (typeof HISTORY_RANGES)[number]["id"];

/** The `from` for a range, or `undefined` for "All retained" (send neither `from` nor `to`). */
export function rangeStart(id: HistoryRangeId, now: number = Date.now()): string | undefined {
  const range = HISTORY_RANGES.find((r) => r.id === id) ?? HISTORY_RANGES[2];
  return range.ms === null ? undefined : new Date(now - range.ms).toISOString();
}

/** "A day" for a retention period in seconds. */
export function retentionText(secs: number): string {
  const days = Math.round(secs / 86_400);
  if (days >= 1) return `${days} ${days === 1 ? "day" : "days"}`;
  const hours = Math.max(1, Math.round(secs / 3_600));
  return `${hours} ${hours === 1 ? "hour" : "hours"}`;
}
