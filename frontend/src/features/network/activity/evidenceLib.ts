import type {
  DnsResponseError,
  DnsResponseOutcome,
  EventDecision,
  EventSource,
  EventsCapabilities,
  NetworkEvent,
} from "@/features/network/runtime/types";

/** The gateway turned the lookup away early, so there is no name. Not "malformed". */
const WITHHELD_QUESTION_REASON = "Stopped before the name was read";

const DNS_REASON_TEXT: Record<string, string> = {
  badvers: WITHHELD_QUESTION_REASON,
  client_access_denied: WITHHELD_QUESTION_REASON,
  admission_limited: WITHHELD_QUESTION_REASON,
  admission_full: WITHHELD_QUESTION_REASON,
  admission_any_guard: WITHHELD_QUESTION_REASON,
  malformed: "Malformed query",
  non_query: "Not a standard query",
};

/** Plain reason text for a DNS row. Unknown codes are returned as they are. */
export function dnsReasonText(code: string): string {
  return DNS_REASON_TEXT[code] ?? code;
}

/** The decision to present. Older locally generated rows have only the legacy `effect`. */
export function eventDecision(event: Pick<NetworkEvent, "decision" | "effect">): EventDecision {
  if (event.decision) return event.decision;
  return event.effect === "allow" || event.effect === "deny" ? event.effect : "unknown";
}

export function decisionLabel(decision: EventDecision): string {
  if (decision === "deny") return "Blocked";
  if (decision === "allow") return "Allowed";
  return "Unknown";
}

/** Plain-language response outcomes. These describe the response, never the policy decision. */
export const RESPONSE_OUTCOME_LABEL: Record<DnsResponseOutcome, string> = {
  answered: "Answered",
  denied: "Refused",
  error: "Error",
  send_failed: "Couldn’t send",
  encode_failed: "Couldn’t encode",
  no_response: "No response",
  not_processed: "Not processed",
};

export const RESPONSE_ERROR_LABEL: Record<DnsResponseError, string> = {
  send_failed: "Couldn’t send the query",
  encode_failed: "Couldn’t encode the query",
  no_response: "No answer from the DNS server",
  parse_failed: "Couldn’t parse the response",
};

const RCODE_NAMES: Record<number, string> = {
  0: "NOERROR",
  1: "FORMERR",
  2: "SERVFAIL",
  3: "NXDOMAIN",
  4: "NOTIMP",
  5: "REFUSED",
};

/** Stable name when known, numeric fallback otherwise. */
export function rcodeLabel(code: number): string {
  return RCODE_NAMES[code] ?? `RCODE ${code}`;
}

export const UNRECOGNISED_DEVICE = "Unrecognised device";

// ── What the event store can answer ─────────────────────────────────────────

export function sourceSupported(
  capabilities: EventsCapabilities,
  source: EventSource | "all" | undefined,
): boolean {
  return !source || source === "all" || capabilities.sources.includes(source);
}

export const UNLABELLED_DEVICE = "Unlabelled device";
