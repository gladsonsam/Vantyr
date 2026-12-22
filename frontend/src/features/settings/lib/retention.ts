import type { RetentionPolicy } from "@/api/types";
import { parseRetentionField } from "@/features/agent-settings/retentionForm";

export type RetentionKey = keyof RetentionPolicy;
export type RetentionFields = Record<RetentionKey, string>;

/** The three kinds of raw data the server prunes, labelled like the tools that show them. */
export const RETENTION_KINDS: readonly { key: RetentionKey; label: string }[] = [
  { key: "keylog_days", label: "Keystrokes" },
  { key: "window_days", label: "App windows and activity" },
  { key: "url_days", label: "Websites" },
];

const limitText = (days: number | null | undefined) => (days ? String(days) : "");

/** Typed text that means the server's value (null, missing or 0 = keep forever, shown as an empty box). */
export function toRetentionFields(policy: {
  keylog_days?: number | null;
  window_days?: number | null;
  url_days?: number | null;
}): RetentionFields {
  return {
    keylog_days: limitText(policy.keylog_days),
    window_days: limitText(policy.window_days),
    url_days: limitText(policy.url_days),
  };
}

export interface ParsedRetention {
  /** `null` while the text is not a usable value, or when it means "keep forever" (blank or 0). */
  days: number | null;
  error: string | null;
}

/** What one box means: blank or 0 keep forever (`days` null), 1 to 36500 is a limit, anything else is an error. */
export function parseRetentionText(text: string): ParsedRetention {
  const parsed = parseRetentionField(text, "global");
  return { days: parsed.value, error: parsed.error };
}

export function parseRetentionFields(
  fields: RetentionFields,
): Record<RetentionKey, ParsedRetention> {
  return {
    keylog_days: parseRetentionText(fields.keylog_days),
    window_days: parseRetentionText(fields.window_days),
    url_days: parseRetentionText(fields.url_days),
  };
}

/** The request body: 0 and blank are sent as null, meaning no automatic deletion. */
export function retentionBody(parsed: Record<RetentionKey, ParsedRetention>): RetentionPolicy {
  return {
    keylog_days: parsed.keylog_days.days,
    window_days: parsed.window_days.days,
    url_days: parsed.url_days.days,
  };
}

export function fmtDays(days: number | null | undefined): string {
  if (days == null) return "forever";
  return days === 1 ? "1 day" : `${days} days`;
}

/** True when `next` keeps data for a shorter time than `saved` (forever is the longest). */
export function shortensRetention(saved: number | null | undefined, next: number | null): boolean {
  if (next === null) return false;
  return saved == null || next < saved;
}
