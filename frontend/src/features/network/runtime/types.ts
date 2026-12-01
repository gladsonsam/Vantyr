/**
 * Vantyr Network runtime view models: gateways, policy, DNS, proxy and events.
 *
 * The server has no API for these yet. These types are the contract the UI is built against; a
 * {@link NetworkRuntimeSource} supplies them. The real source reports "unavailable"; only the demo
 * build supplies fixtures. Nothing here is inferred from a saved policy: "saved" and "enforced" are
 * separate fields on purpose.
 */

/** Something the server may not support yet. The UI shows `reason`, never a made-up value. */
export type Availability<T> =
  { state: "unavailable"; reason: string } | { state: "ready"; data: T };

/**
 * What a gateway can honestly claim for one capability. There is no "protected": a capability is
 * enforced only while a gateway reports it, and some traffic never passes a gateway at all.
 */
export type Coverage = "enforced" | "offline" | "unsupported" | "unknown" | "bypassed";

export type CapabilityId =
  "dns_filtering" | "local_records" | "encrypted_dns" | "http_proxy" | "https_inspection";

export interface GatewayCapability {
  id: CapabilityId;
  coverage: Coverage;
  /** Why, when it is not simply "enforced". */
  detail?: string;
}

export interface GatewayWarning {
  id: string;
  severity: "info" | "warning" | "critical";
  message: string;
  action?: { label: string; to: string };
}

/** `verified` needs a gateway-reported canary; an acknowledgement alone never earns it. */
export type Verification = "verified" | "unverified" | "failed";

export interface Gateway {
  id: string;
  kind: "dns" | "proxy";
  name: string;
  online: boolean;
  lastSeenAt: string | null;
  /** Revision the gateway last acknowledged applying. */
  appliedRevision: number | null;
  acknowledgedAt: string | null;
  verification: Verification;
  verifiedAt: string | null;
  capabilities: GatewayCapability[];
  warnings: GatewayWarning[];
}

export interface RevisionState {
  /** Newest revision any gateway has acknowledged. */
  applied: number | null;
  /** A saved proposal. Saving never enforces it. */
  proposal: number | null;
  proposalSavedAt: string | null;
}

export interface NetworkOverview {
  timezone: string;
  revisions: RevisionState;
  gateways: Gateway[];
}

// ── Policy ──────────────────────────────────────────────────────────────────

export type Effect = "allow" | "deny";
export type Weekday = "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun";

export interface DomainMatch {
  kind: "exact" | "suffix";
  value: string;
}

export interface ScheduleWindow {
  days: Weekday[];
  /** 24-hour "HH:MM" in the household timezone. */
  from: string;
  to: string;
}

export interface PolicyRule {
  id: string;
  effect: Effect;
  match: DomainMatch;
  reason: string;
  schedule: ScheduleWindow | null;
}

export interface ScopedRules {
  scopeId: string;
  label: string;
  rules: PolicyRule[];
}

export interface PolicyException {
  id: string;
  scopeLabel: string;
  match: DomainMatch;
  effect: Effect;
  reason: string;
  approvedBy: string;
  expiresAt: string;
}

export interface PolicySnapshot {
  revision: number;
  savedAt: string;
  timezone: string;
  defaultEffect: Effect;
  /** Seconds a gateway keeps enforcing its last known policy when the server is unreachable. */
  staleAfterSeconds: number;
  /** Household baseline. Deny only, and nothing below it can override it. */
  baseline: PolicyRule[];
  deviceDefaults: ScopedRules[];
  /** Applies only to a verified person on an assigned device. */
  personRules: ScopedRules[];
  exceptions: PolicyException[];
}

export interface PolicyView {
  /** What gateways were told to enforce, or `null` before any revision was applied. */
  applied: PolicySnapshot | null;
  /** Saved but not yet applied. Never enforced until a gateway acknowledges it. */
  proposal: PolicySnapshot | null;
}

export type PolicyEdit =
  | {
      kind: "add_rule";
      layer: "baseline" | "device" | "person";
      scopeId: string | null;
      rule: Omit<PolicyRule, "id">;
    }
  | { kind: "remove_rule"; ruleId: string }
  | { kind: "discard_proposal" };

// ── DNS ─────────────────────────────────────────────────────────────────────

export interface DnsUpstream {
  address: string;
  protocol: "udp" | "tcp" | "dot" | "doh" | "doq" | "h3";
  healthy: boolean;
}

export interface DnsListSubscription {
  id: string;
  name: string;
  entries: number;
  lastRefreshedAt: string | null;
  error: string | null;
}

export interface DnsRewrite {
  id: string;
  name: string;
  kind: "A" | "AAAA" | "CNAME";
  value: string;
}

/**
 * What the DNS gateway reports about the settings version it runs. "Applied" is gateway-reported and
 * never independently verified.
 */
export interface DnsSettingsStatus {
  /** The latest settings are durably stored on the server. */
  saved: boolean;
  /** The settings version the gateway last reported applying, or `null` if it never has. */
  appliedVersion: number | null;
  /** When the gateway reported `appliedVersion`. */
  reportedAt: string | null;
}

/**
 * Which of the demo-only DNS runtime settings the source supports; a control whose flag is `false` shows
 * "Not available yet" instead of a working control. Cache enable, size, TTL bounds, the blocked-response
 * mode and cache clear are NOT here: the server manages those through the DNS management API.
 */
export interface DnsSupportedSettings {
  serveExpired: boolean;
  rateLimit: boolean;
  retention: boolean;
}

export interface DnsView {
  supportedSettings: DnsSupportedSettings;
  /** Where these settings came from. Only the demo supplies them today; the real source is unavailable. */
  source: "demo" | "server";
  /** Counter for DNS runtime settings only. It is not the policy revision. Used for compare-and-set. */
  settingsVersion: number;
  settingsStatus: DnsSettingsStatus;
  filtering: Availability<{
    allow: DomainMatch[];
    block: DomainMatch[];
  }>;
  lists: Availability<DnsListSubscription[]>;
  rewrites: Availability<DnsRewrite[]>;
  upstreams: Availability<{
    mode: "sequential" | "parallel" | "fastest";
    servers: DnsUpstream[];
    bootstrap: string[];
    fallback: string[];
  }>;
  cache: Availability<{ entries: number; serveStale: boolean }>;
  access: Availability<{ rateLimitPerSecond: number | null; allowedClients: string[] }>;
  encrypted: Availability<
    {
      transport: "doh" | "dot" | "doq" | "h3";
      coverage: Coverage;
      certificateExpiresAt: string | null;
    }[]
  >;
  logging: Availability<{ retentionDays: number; keepClientAddress: boolean }>;
  services: Availability<{ blockedServices: string[]; safeSearch: boolean; categories: string[] }>;
}

// ── Proxy ───────────────────────────────────────────────────────────────────

export interface ProxyView {
  listener: Availability<{
    address: string;
    protocols: ("http" | "connect")[];
    destinationPolicy: string;
  }>;
  credentials: Availability<
    { id: string; label: string; createdAt: string; lastUsedAt: string | null; revoked: boolean }[]
  >;
  inspection: Availability<ProxyInspection>;
}

export type TrustState = "not_enabled" | "pending_trust" | "trusted" | "rotating" | "retired";

export interface ProxyInspection {
  enabled: boolean;
  trust: TrustState;
  /** Public certificate fingerprint only. The signing key never reaches the browser. */
  caFingerprint: string | null;
  caNotAfter: string | null;
  /** Devices that currently report trusting this CA. */
  trustingDevices: number;
  totalDevices: number;
  exceptions: { id: string; scopeLabel: string; host: string; expiresAt: string; reason: string }[];
  pinnedApps: { id: string; name: string; note: string }[];
}

// ── Proxy access ────────────────────────────────────────────────────────────

/**
 * A proxy sign-in credential: how the proxy tells which person is using a device. It is NOT any of:
 * a gateway worker token (how a gateway authenticates to the server), a BYOD setup grant (how a device
 * is enrolled), or HTTPS-inspection CA trust (what lets the proxy read encrypted traffic).
 */
export interface ProxyCredentialView {
  id: string;
  /** Equals the device label when issued for one device, so a device's Proxy tab can match by label. */
  label: string;
  /** The person this credential belongs to. Actions on a person use this id, never the display name. */
  personId: string | null;
  personLabel: string | null;
  deviceId: string | null;
  createdAt: string;
  expiresAt: string | null;
  lastUsedAt: string | null;
  revoked: boolean;
  revokedAt: string | null;
  scopes: string[];
}

/** A live proxy sign-in. The evidence it earns is "proxy sign-in", nothing stronger. */
export interface ProxySessionView {
  id: string;
  credentialId: string;
  deviceId: string;
  personLabel: string;
  startedAt: string;
  lastActiveAt: string;
  expiresAt: string;
  evidence: "proxy sign-in";
  revoked: boolean;
}

export interface ProxyAccessView {
  credentials: ProxyCredentialView[];
  sessions: ProxySessionView[];
  enrollment: { available: boolean; reason?: string };
}

export interface IssueProxyCredentialInput {
  personId: string;
  deviceId: string | null;
  label: string;
  expiresInHours: number;
}

export interface IssuedProxyCredential {
  credential: ProxyCredentialView;
  /** Shown once, when issued. It is never listed again and cannot be recovered. */
  secret: string;
}

// ── Events ──────────────────────────────────────────────────────────────────

export type EventSource = "dns" | "proxy" | "agent";
/** A policy decision including the un-evaluated state. Distinct from a response outcome. */
export type EventDecision = "allow" | "deny" | "unknown";

export type DnsResponseOutcome =
  | "answered"
  | "denied"
  | "error"
  | "send_failed"
  | "encode_failed"
  | "no_response"
  | "not_processed";

export type DnsResponseError = "send_failed" | "encode_failed" | "no_response" | "parse_failed";
/**
 * `observed` is a DNS worker's network observation of a device: the weakest evidence that still names
 * something, never a person and never a verified sign-in.
 */
export type IdentityEvidence = "verified" | "asserted" | "weak" | "unknown" | "observed";

/** DNS-only detail of one observation. Absent on proxy/agent events. */
export interface DnsEventDetail {
  /** When the server stored the observation (the event's `at` is when the worker observed it). */
  receivedAt: string;
  queryType: string;
  protocol: string;
  appliedRule: string | null;
  filterBlocked: boolean;
  filterSourceId: string | null;
  filterSourceKind: "list" | "service" | null;
  deniedAliasTarget: string | null;
  /** The peer address the DNS server saw. Never a person and never an inventory device identity. */
  clientAddress?: string;
  clientHostname?: string;
  currentCategory?: {
    key: string;
    classifierId: string;
    revision: number;
  };
  blockCategory?: string;
  blockListTitle?: string;
  /** The actual response outcome. Distinct from the allow/block policy decision. */
  responseOutcome?: DnsResponseOutcome;
  /** DNS response code when reported; absence is not a code. */
  responseRcode?: number;
  /** Static error code when reported; unknown codes are dropped, not guessed. */
  responseError?: DnsResponseError;
}

export interface NetworkEvent {
  id: string;
  /** For a grouped row, the most recent observation. */
  at: string;
  source: EventSource;
  /** `null` for a client the server could not map to a device, such as an unmapped IP address. */
  deviceId: string | null;
  deviceLabel: string;
  /** The client address, when the server reports one. Shown for an unrecognised device. */
  clientAddress?: string;
  clientHostname?: string;
  blockCategory?: string;
  blockListTitle?: string;
  personLabel: string | null;
  evidence: IdentityEvidence;
  /**
   * A domain for DNS. DNS is a domain decision, not a visited URL. Empty when the name was
   * withheld; the row's reason explains it, and no name is invented.
   */
  subject: string;
  /** Policy decision, now tri-state for null-policy rows. Use `decision` to present a row. */
  effect: EventDecision;
  /**
   * The observed policy decision. `unknown` when `allow` was not evaluated or reported; present on
   * server-backed DNS rows. Absent on locally generated demo rows, where `effect` is authoritative.
   */
  decision?: EventDecision;
  reason: string;
  /** The policy revision the gateway reported, or `null` when it reported none. */
  revision: number | null;
  /** Events describing one action share this id, so one visit is not counted three times. `null` when none was reported. */
  correlationId: string | null;
  /** Only DNS observations from the real server carry this. */
  dns?: DnsEventDetail;
  /**
   * How many times the gateway observed this host or domain in this row (1 for a raw row). These are
   * observations of a domain or host, not browser visits or page history.
   */
  observations: number;
  /** Only on grouped rows (`grouping: "by_host"`). */
  firstSeenAt?: string;
  lastSeenAt?: string;
}

export type EventsGrouping = "raw" | "by_host";

export interface EventsQuery {
  /** Only this device's events. Household-wide when omitted. */
  deviceId?: string;
  /** Only events from clients that map to no known device. Wins over `deviceId`. */
  unrecognisedDevices?: boolean;
  /** Case-insensitive substring match on the domain or host. */
  search?: string;
  source?: EventSource | "all";
  decision?: Effect | "all";
  /** ISO timestamps, inclusive. */
  from?: string;
  to?: string;
  /** "raw" is one row per observation; "by_host" collapses repeats of a host per device and decision. */
  grouping?: EventsGrouping;
  /** Opaque `nextCursor` of the previous page; omit for the first page. */
  cursor?: string;
  limit: number;
}

export interface EventsRetention {
  keepDays: number;
  oldestStoredAt: string | null;
  storedCount: number;
  /** The most rows the store keeps, or `null` when there is no row cap. */
  capCount: number | null;
}

/**
 * What the event store can answer. The first real backend records DNS only, so proxy or agent history
 * and by-host grouping can be unsupported. Unsupported is not "no activity": never show it as empty.
 */
export interface EventsCapabilities {
  sources: EventSource[];
  grouping: EventsGrouping[];
  /** Whether the "Unrecognised devices" filter works. The real server cannot filter on "no device". */
  unrecognisedFilter: boolean;
}

export interface EventsPage {
  events: NetworkEvent[];
  capabilities: EventsCapabilities;
  /** Rows matching the query, or `null` when the source cannot count cheaply. */
  total?: number | null;
  hasMore: boolean;
  nextCursor: string | null;
  retention: EventsRetention;
  /**
   * The range may be incomplete. For the real DNS store this is a conservative warning (the count cap
   * may have evicted older rows, or offset paging was capped), never proof of eviction or its cause.
   */
  truncated: boolean;
  /** Offset paging hit its cap. The real source always offers a cursor, so this is normally false. */
  paginationLimited?: boolean;
  /** Counts only what workers reported. Not visits, not complete history. Set by the real source. */
  observedOnly?: boolean;
  /** Newest `received_at` among retained rows, when reported. Not online status or a heartbeat. */
  lastIngestAt?: string;
}

// ── Proxy request history ───────────────────────────────────────────────────

/**
 * One request a proxy worker reported. Origin and path only (never a query string, body or header). The
 * person is the worker's claim, not something the server verified, and a response status is the response
 * head, not proof that the page finished loading. Many requests can make up one page view.
 */
export interface ProxyObservation {
  /** The stored row id. Stable, so a list never shows a row twice. */
  id: string;
  observedAt: string;
  /** When the server stored it. */
  receivedAt: string;
  deviceId: string;
  /** Worker-reported only; never inferred from the device's owner or its address. */
  reportedPersonId: string | null;
  identityAssurance: "worker_device" | "worker_session";
  /** `inspected_https` means the proxy read the request inside HTTPS; plain http needs no inspection. */
  visibility: "plain_http" | "inspected_https" | "connect";
  method: string;
  origin: string;
  path: string;
  allowed: boolean;
  /** A fixed decision code from the worker. Shown as a plain sentence, never branched on. */
  reasonCode: string;
  filterSource?: { sourceId: string; sourceKind: "list" | "service"; revision: number };
  responseStatus: number | null;
  policyRevision: number;
}

export interface ProxyHistoryQuery {
  deviceId?: string;
  personId?: string;
  /** ISO timestamps. At most 30 days, and `to` may not be in the future (omit it for "now"). */
  from?: string;
  to?: string;
  /** The previous page's `nextCursor`; omit for the newest page. */
  cursor?: string;
  limit: number;
}

export interface ProxyHistoryPage {
  events: ProxyObservation[];
  nextCursor: string | null;
  retentionSecs: number;
  /** The most observations the server keeps per household. */
  retainedEventCap: number;
}

/** Counts of retained observations. Not active connections, bytes or total browsing. */
export interface ProxyCounts {
  observedRequests: number;
  allowed: number;
  denied: number;
  plainHttp: number;
  inspectedHttps: number;
  lastSeen: string | null;
  retentionSecs: number;
}

// ── DNS statistics ──────────────────────────────────────────────────────────

export type StatsRange = "24h" | "7d" | "30d";

export interface DnsStatsQuery {
  /** Only this device's queries; omit for the whole household. */
  deviceId?: string;
  range: StatsRange;
}

export type ProxyStatsQuery = DnsStatsQuery;

/** What a statistics response actually covers. Never claim `requested` when `shortened` is true. */
export interface StatsWindow {
  requested: StatsRange;
  actualStart: string;
  actualEnd: string;
  /** Whole days of data that exist inside the request. */
  retainedDays: number;
  shortened: boolean;
  /** The requested window bounds. Chart axes and empty states use these, not the actual bounds. Real source only. */
  requestedStart?: string;
  requestedEnd?: string;
  /**
   * Why the window is shorter than requested: the configured retention in days, the event count cap
   * evicting older rows, or neither (`none`, not shortened).
   */
  limitedBy: StatsLimit;
}

/**
 * `unknown` means "may be incomplete, cause not known": the real server's `shortened` is a conservative
 * warning that cannot tell retention days from the count cap, and it is not proof anything was removed.
 */
export type StatsLimit = "days" | "count_cap" | "unknown" | "none";

export interface DomainCount {
  domain: string;
  count: number;
}

/** One DNS statistics bucket. The server reports a total per bucket only, so `blocked` can be absent. */
export interface DnsSeriesPoint {
  at: string;
  total: number;
  blocked?: number;
}

/** Counts of DNS queries answered, bucketed over time. These are domain decisions, not page visits. */
export interface DnsStats {
  /** Queries observed in the window: observations, not visits. */
  observations: number;
  blockedObservations: number;
  window: StatsWindow;
  /** Oldest first; evenly spaced buckets across the requested range. Sums to `observations` on the real source. */
  series: DnsSeriesPoint[];
  topDomains: DomainCount[];
  topBlocked: DomainCount[];
  /** Allowed decisions (a policy decision, not answer success). Real source only. */
  allowed?: number;
  /** Queries that mapped to no device. Real source only. */
  unknownDeviceQueries?: number;
  /** Real source only. Counts per device id; the server sends no labels. */
  topDevices?: { deviceId: string; count: number }[];
  /** Newest `received_at` among retained rows, when reported. Not online status or a heartbeat. */
  lastIngestAt?: string;
  /** Unknown-policy lookups, when reported. Kept separate: never part of allowed or blocked. */
  unknownDecisions?: number;
  /** Whether each top list was cut at its cap. Real source only. */
  topTruncated?: { domains: boolean; blocked: boolean; devices: boolean };
  /** Store state at read time. Real source only. */
  retention?: {
    keepDays: number;
    oldestStoredAt: string | null;
    newestStoredAt: string | null;
    storedCount: number;
    capCount: number;
  };
}

/** Counts of proxy requests decided, bucketed over time. Hosts only: never full URLs or page contents. */
export interface ProxyStats {
  observations: number;
  blockedObservations: number;
  window: StatsWindow;
  /** Requests whose HTTPS traffic was inspected (needs a trusted CA on the device). */
  inspected: number;
  /** Oldest first; evenly spaced buckets across the range. */
  series: { at: string; total: number; blocked: number }[];
  /** `domain` holds the destination host. */
  topHosts: DomainCount[];
  topBlocked: DomainCount[];
}

// ── Actions ─────────────────────────────────────────────────────────────────

/** The result of asking a gateway to confirm it can still reach, and decide for, a device. */
export interface ConnectionCheck {
  ok: boolean;
  ms: number;
  detail: string;
}

export interface DnsSettingsPatch {
  cache?: Partial<{ serveStale: boolean }>;
  rateLimitPerSecond?: number | null;
  retentionDays?: number;
}

/** The settings version the edit was based on: a stale write is rejected rather than overwriting someone else. */
export interface DnsUpdateOptions {
  expectedSettingsVersion: number;
}

/** A compare-and-set write lost to a newer version. Reload before retrying. */
export class RuntimeConflictError extends Error {
  readonly kind = "conflict";
  constructor(message = "The DNS settings changed since you loaded them") {
    super(message);
    this.name = "RuntimeConflictError";
  }
}
