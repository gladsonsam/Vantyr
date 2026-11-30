import type {
  DnsEventEffect,
  DnsEventResponseError,
  DnsEventResponseOutcome,
  DnsReporter,
  DnsReportersResponse,
  DnsEventsRequest,
  DnsStatsRequest,
  DnsStatsWindowId,
} from "@/api/types";

/**
 * Strict client-side mirror of the DNS events/stats query rules
 * (server/src/network/dns_events_dto.rs and dns_events_service.rs). The server stays authoritative
 * and answers 400 `{ "error": message }` for anything unknown or out of bounds; this refuses the same
 * inputs before a round trip. Unknown parameters are never sent because only known ones are built.
 */

const DNS_EVENTS_LIMITS = {
  maxPageLimit: 200,
  defaultPageLimit: 50,
  maxOffset: 100_000,
  maxCursorLen: 128,
  maxDomainLen: 253,
  maxReasonLen: 64,
  maxAgeDays: 30,
  maxFutureSkewSecs: 60,
} as const;

const DNS_STATS_WINDOWS: readonly DnsStatsWindowId[] = ["1h", "24h", "7d", "30d"];

/** Response codes accepted from a read row. Anything else becomes unknown, never an error. */
const RESPONSE_OUTCOMES: readonly DnsEventResponseOutcome[] = [
  "answered",
  "denied",
  "error",
  "send_failed",
  "encode_failed",
  "no_response",
  "not_processed",
];
const RESPONSE_ERRORS: readonly DnsEventResponseError[] = [
  "send_failed",
  "encode_failed",
  "no_response",
  "parse_failed",
];
const EFFECTS: readonly DnsEventEffect[] = ["allow", "deny", "unknown"];

export class DnsEventsParamError extends Error {
  readonly field: string;
  constructor(field: string, message: string) {
    super(message);
    this.name = "DnsEventsParamError";
    this.field = field;
  }
}

export function isDnsEventsParamError(e: unknown): e is DnsEventsParamError {
  return e instanceof DnsEventsParamError;
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const CURSOR = /^[A-Za-z0-9_-]+$/;
const SECRET_MARKERS = [
  "password",
  "passwd",
  "secret",
  "token",
  "api_key",
  "apikey",
  "authorization",
  "bearer ",
  "cookie",
  "credential",
  "private_key",
  "session_id",
];

/** The server's free-text gate: no URLs, userinfo, query/fragment, `..`, control characters or secret markers. */
function cleanToken(value: string, max: number, domainShaped: boolean): boolean {
  if (value.length === 0 || value.length > max) return false;
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f-\u009f]/.test(value)) return false;
  const lower = value.toLowerCase();
  if (["://", "@", "?", "#", ".."].some((bad) => lower.includes(bad))) return false;
  if (SECRET_MARKERS.some((marker) => lower.includes(marker))) return false;
  if (domainShaped) return /^[A-Za-z0-9_.-]*$/.test(value.replace(/\.+$/, ""));
  return true;
}

function instant(field: string, raw: string): number {
  const ms = Date.parse(raw.trim());
  if (Number.isNaN(ms))
    throw new DnsEventsParamError(field, `${field} must be an RFC 3339 timestamp`);
  return ms;
}

function intIn(field: string, value: number, min: number, max: number): number {
  if (!Number.isInteger(value) || value < min || value > max) {
    throw new DnsEventsParamError(field, `${field} must be a whole number from ${min} to ${max}`);
  }
  return value;
}

function validateDnsEventDeviceId(value: string): string {
  const trimmed = value.trim();
  if (!UUID.test(trimmed)) throw new DnsEventsParamError("device_id", "device_id must be a UUID");
  return trimmed;
}

/**
 * Builds the events query string (no leading `?`) or throws {@link DnsEventsParamError}. Refuses
 * cursor together with offset, `from` after `to`, `from` older than 30 days, `to` more than 60 s ahead.
 */
export function buildDnsEventsQuery(q: DnsEventsRequest, now: Date = new Date()): string {
  const p = new URLSearchParams();
  if (q.domain !== undefined && q.domain.trim() !== "") {
    const domain = q.domain.trim();
    if (
      !cleanToken(domain, DNS_EVENTS_LIMITS.maxDomainLen, true) ||
      domain.replace(/\.+$/, "") === ""
    ) {
      throw new DnsEventsParamError("domain", "Search with part of a domain name only");
    }
    p.set("domain", domain);
  }
  if (q.deviceId !== undefined) p.set("device_id", validateDnsEventDeviceId(q.deviceId));
  if (q.reason !== undefined && q.reason.trim() !== "") {
    const reason = q.reason.trim();
    if (!cleanToken(reason, DNS_EVENTS_LIMITS.maxReasonLen, false)) {
      throw new DnsEventsParamError("reason", "reason is not a valid reason code");
    }
    p.set("reason", reason);
  }
  if (q.allow !== undefined) p.set("allow", q.allow ? "true" : "false");
  if (q.source !== undefined) {
    if (q.source !== "dns")
      throw new DnsEventsParamError("source", "Only DNS observations are available");
    p.set("source", "dns");
  }
  let from: number | undefined;
  let to: number | undefined;
  if (q.from !== undefined) from = instant("from", q.from);
  if (q.to !== undefined) to = instant("to", q.to);
  const nowMs = now.getTime();
  const earliest = nowMs - DNS_EVENTS_LIMITS.maxAgeDays * 86_400_000;
  const latest = nowMs + DNS_EVENTS_LIMITS.maxFutureSkewSecs * 1000;
  if (from !== undefined && to !== undefined && from > to) {
    throw new DnsEventsParamError("from", "from must not be after to");
  }
  if (from !== undefined && from < earliest) {
    throw new DnsEventsParamError("from", "Observations are only kept for up to 30 days");
  }
  if (to !== undefined && to > latest) {
    throw new DnsEventsParamError("to", "to cannot be in the future");
  }
  // The server's default `from` is now - 24h; an explicit `to` older than that is a from > to error.
  if (q.from === undefined && to !== undefined && to < nowMs - 86_400_000) {
    throw new DnsEventsParamError("from", "Give a from time when to is more than 24 hours ago");
  }
  if (q.from !== undefined) p.set("from", q.from.trim());
  if (q.to !== undefined) p.set("to", q.to.trim());
  if (q.limit !== undefined) {
    p.set("limit", String(intIn("limit", q.limit, 1, DNS_EVENTS_LIMITS.maxPageLimit)));
  }
  if (q.cursor !== undefined && q.offset !== undefined) {
    throw new DnsEventsParamError("cursor", "cursor and offset cannot be used together");
  }
  if (q.offset !== undefined) {
    p.set("offset", String(intIn("offset", q.offset, 0, DNS_EVENTS_LIMITS.maxOffset)));
  }
  if (q.cursor !== undefined) {
    const cursor = q.cursor.trim();
    if (
      cursor.length === 0 ||
      cursor.length > DNS_EVENTS_LIMITS.maxCursorLen ||
      !CURSOR.test(cursor)
    ) {
      throw new DnsEventsParamError("cursor", "cursor is not valid");
    }
    p.set("cursor", cursor);
  }
  return p.toString();
}

/** Builds the stats query string (no leading `?`) or throws {@link DnsEventsParamError}. */
export function buildDnsStatsQuery(q: DnsStatsRequest): string {
  const p = new URLSearchParams();
  if (q.window !== undefined) {
    if (!DNS_STATS_WINDOWS.includes(q.window)) {
      throw new DnsEventsParamError("window", "window must be 1h, 24h, 7d or 30d");
    }
    p.set("window", q.window);
  }
  if (q.deviceId !== undefined) p.set("device_id", validateDnsEventDeviceId(q.deviceId));
  return p.toString();
}

// ── Read-row tolerance ──────────────────────────────────────────────────────
//
// The server's v2 projection is still being confirmed. These helpers accept the new keys when they
// are well formed and turn absence or invalid values into "unknown" (undefined). They never throw,
// so an older row or an unexpected value cannot break the activity list.

/** A non-empty string token (query name or query type), or undefined. Never invents a value. */
export function sanitizeDnsName(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() !== "" ? value : undefined;
}

/** The policy decision. `undefined` means not evaluated / unknown, never Allowed or Blocked. */
export function sanitizeDnsAllow(value: unknown): boolean | undefined {
  return typeof value === "boolean" ? value : undefined;
}

/** Only the three known effects survive; an unexpected token becomes "unknown", never a decision. */
export function sanitizeDnsEffect(value: unknown): DnsEventEffect | undefined {
  return typeof value === "string" && EFFECTS.includes(value as DnsEventEffect)
    ? (value as DnsEventEffect)
    : undefined;
}

/** A non-negative whole-number count, or undefined. Never folded into allowed or blocked. */
export function sanitizeDnsCount(value: unknown): number | undefined {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 ? value : undefined;
}

/** A parseable ISO timestamp, or undefined. Never an online or freshness signal. */
export function sanitizeDnsTimestamp(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const iso = value.trim();
  return iso !== "" && !Number.isNaN(Date.parse(iso)) ? iso : undefined;
}

/** A peer address the DNS server saw: a string of at most 45 chars, with no port. */
export function sanitizeDnsClientAddress(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const address = value.trim();
  if (address.length === 0 || address.length > 45) return undefined;
  // A bare IPv4 or a bracketed IPv6 with a trailing port is not a canonical peer address.
  const withPort = /:\d{1,5}$/.test(address);
  if (withPort && (address.split(":").length === 2 || address.includes("]"))) return undefined;
  return address;
}

/** A DNS response code in 0..4095, or undefined. */
export function sanitizeDnsRcode(value: unknown): number | undefined {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 4095
    ? value
    : undefined;
}

export function sanitizeDnsOutcome(value: unknown): DnsEventResponseOutcome | undefined {
  return typeof value === "string" && RESPONSE_OUTCOMES.includes(value as DnsEventResponseOutcome)
    ? (value as DnsEventResponseOutcome)
    : undefined;
}

export function sanitizeDnsError(value: unknown): DnsEventResponseError | undefined {
  return typeof value === "string" && RESPONSE_ERRORS.includes(value as DnsEventResponseError)
    ? (value as DnsEventResponseError)
    : undefined;
}

// ── Reporter status read ────────────────────────────────────────────────────
//
// The route is new and uncompiled. A malformed field becomes a neutral fallback; a response that is
// not an envelope at all returns null so the caller can show "Reporting status unavailable".

const MAX_REPORTERS = 128;
const MAX_COUNTER = 2_147_483_647;

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function sanitizeReporterCounter(value: unknown): number {
  const count = sanitizeDnsCount(value);
  return count !== undefined && count <= MAX_COUNTER ? count : 0;
}

function sanitizeAge(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
}

function sanitizeReporter(value: unknown): DnsReporter | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const gatewayId = typeof raw.gateway_id === "string" ? raw.gateway_id.trim() : "";
  if (!gatewayId) return null;
  const counters = asRecord(raw.counters) ?? {};
  const bootId = typeof raw.boot_id === "string" && UUID.test(raw.boot_id) ? raw.boot_id : null;
  return {
    gateway_id: gatewayId,
    boot_id: bootId,
    observed_at: sanitizeDnsTimestamp(raw.observed_at) ?? null,
    last_accepted_at: sanitizeDnsTimestamp(raw.last_accepted_at) ?? null,
    last_reporter_report_at: sanitizeDnsTimestamp(raw.last_reporter_report_at) ?? null,
    report_present: raw.report_present === true,
    age_seconds: sanitizeAge(raw.age_seconds),
    stale: raw.stale === true,
    counters: {
      emitted: sanitizeReporterCounter(counters.emitted),
      sent: sanitizeReporterCounter(counters.sent),
      acked: sanitizeReporterCounter(counters.acked),
      rejected: sanitizeReporterCounter(counters.rejected),
      dropped_retry: sanitizeReporterCounter(counters.dropped_retry),
      lost_queue: sanitizeReporterCounter(counters.lost_queue),
      invalid: sanitizeReporterCounter(counters.invalid),
    },
    counters_saturated: raw.counters_saturated === true,
    prior_run_losses_unknown: raw.prior_run_losses_unknown === true,
  };
}

export function sanitizeDnsReportersResponse(value: unknown): DnsReportersResponse | null {
  const raw = asRecord(value);
  if (!raw || !Array.isArray(raw.reporters)) return null;
  return {
    server_as_of: sanitizeDnsTimestamp(raw.server_as_of) ?? "",
    stale_after_seconds: sanitizeDnsCount(raw.stale_after_seconds) ?? 0,
    reporters: raw.reporters
      .slice(0, MAX_REPORTERS)
      .map(sanitizeReporter)
      .filter((reporter): reporter is DnsReporter => reporter !== null),
    truncated: raw.truncated === true,
  };
}
