import type {
  DnsResponseError,
  DnsResponseOutcome,
  EventDecision,
  EventSource,
  EventsCapabilities,
  EventsGrouping,
  IdentityEvidence,
  NetworkEvent,
} from "@/features/network/runtime/types";

export const EVIDENCE: Record<IdentityEvidence, { label: string; dot: string; text: string }> = {
  verified: { label: "Verified sign-in", dot: "bg-success", text: "text-success" },
  asserted: { label: "Asserted", dot: "bg-info", text: "text-info" },
  weak: { label: "Weak", dot: "bg-warning", text: "text-warning" },
  unknown: { label: "Unknown", dot: "bg-muted-foreground/50", text: "text-muted-foreground" },
  observed: {
    label: "Observed by DNS",
    dot: "bg-muted-foreground/50",
    text: "text-muted-foreground",
  },
};

function evidenceLabel(evidence: IdentityEvidence): string {
  return EVIDENCE[evidence].label;
}

const DNS_PERSON_UNKNOWN = "Person unknown (DNS identifies a device)";

export interface EventPerson {
  /** The person to name, or `null` when none may be claimed. */
  name: string | null;
  /** What to show when `name` is null. */
  fallback: string;
  /** The evidence to display, never stronger than the source can support. */
  evidence: IdentityEvidence;
  /** One line for detail views. */
  evidenceText: string;
}

/**
 * The only place that decides how an event's person is shown. A DNS observation identifies a device,
 * not a person: it never displays a verified sign-in, even if the data says so, because only a proxy
 * sign-in can verify who is using a device. DNS events that carry weaker evidence keep it as given.
 */
export function eventPerson(
  event: Pick<NetworkEvent, "source" | "personLabel" | "evidence">,
): EventPerson {
  const clamped =
    event.source === "dns" && (event.evidence === "verified" || event.evidence === "unknown");
  if (clamped) {
    return {
      name: null,
      fallback: DNS_PERSON_UNKNOWN,
      evidence: "unknown",
      evidenceText: "Unknown. DNS identifies a device, not a person",
    };
  }
  return {
    // A DNS observation names a device only, so its person is never claimed.
    name: event.source === "dns" && event.evidence === "observed" ? null : event.personLabel,
    fallback: event.source === "dns" ? DNS_PERSON_UNKNOWN : "No person identified",
    evidence: event.evidence,
    evidenceText: evidenceLabel(event.evidence),
  };
}

/** Exact copy for pre-policy withholding. Not "malformed" and not "no question". */
export const WITHHELD_QUESTION_REASON = "Question withheld: query stopped before policy evaluation";

const DNS_REASON_TEXT: Record<string, string> = {
  badvers: WITHHELD_QUESTION_REASON,
  client_access_denied: WITHHELD_QUESTION_REASON,
  admission_limited: WITHHELD_QUESTION_REASON,
  admission_full: WITHHELD_QUESTION_REASON,
  admission_any_guard: WITHHELD_QUESTION_REASON,
  malformed: "Malformed query",
  non_query: "Not a standard query",
};

/** Plain reason text for a DNS row. Unknown codes keep their existing wording verbatim. */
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
  denied: "Denied by policy",
  error: "Error",
  send_failed: "Could not send",
  encode_failed: "Could not encode",
  no_response: "No response",
  not_processed: "Not processed",
};

export const RESPONSE_ERROR_LABEL: Record<DnsResponseError, string> = {
  send_failed: "Could not send the query",
  encode_failed: "Could not encode the query",
  no_response: "No response from the upstream server",
  parse_failed: "Could not parse the response",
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

export const UNKNOWN_OUTCOME = "Outcome unknown";

export const UNRECOGNISED_DEVICE = "Unrecognised device";

/** How an event's device is named. A null device id never links to a device page. */
export function eventDevice(event: Pick<NetworkEvent, "deviceId" | "deviceLabel">): {
  label: string;
  linkable: boolean;
} {
  if (event.deviceId === null) return { label: UNRECOGNISED_DEVICE, linkable: false };
  return { label: event.deviceLabel, linkable: true };
}

// ── What the event store can answer ─────────────────────────────────────────

export const NOT_AVAILABLE_YET = "Not available on this server yet";

const SOURCE_NAME: Record<EventSource, string> = { dns: "DNS", proxy: "Proxy", agent: "Agent" };

export function sourceSupported(
  capabilities: EventsCapabilities,
  source: EventSource | "all" | undefined,
): boolean {
  return !source || source === "all" || capabilities.sources.includes(source);
}

export function groupingSupported(
  capabilities: EventsCapabilities,
  grouping: EventsGrouping | undefined,
): boolean {
  return !grouping || capabilities.grouping.includes(grouping);
}

/** Shown instead of a list when the chosen source is unsupported: unsupported is not "no activity". */
export function unsupportedSourceText(source: EventSource): string {
  return `${SOURCE_NAME[source]} history isn’t available yet`;
}

export const UNLABELLED_DEVICE = "Unlabelled device";

/** Server errors a "Load more" can hit once the first page's window has aged out (HTTP 400). */
export const WINDOW_TOO_OLD = "The time window is too old to continue. Refresh the list.";
