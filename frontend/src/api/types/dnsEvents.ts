/**
 * Durable DNS observations and statistics. Wire shapes of
 * `GET /api/network/households/{hid}/dns/events` and `.../dns/stats` (grant `network_admin` or
 * `network_events`), mirroring server/src/network/dns_events_service.rs. Both answers are DIRECT
 * (no wrapper object). Everything here is an OBSERVATION a DNS worker reported: not a visit, not a
 * verified person, not proof of enforcement, and the history has gaps (the server reports only
 * selected paths, a bounded queue can drop rows, workers can be offline). A `client_addr`, when
 * present, is the peer address the DNS server saw: not a person and not a device identity.
 */

export type DnsObservationSource = "dns";
export type DnsUnsupportedSource = "proxy" | "agent";

/** `person_label` is always null and `evidence` is always this weak value. */
export type DnsEventEvidence = "network_observation";

export type DnsEventFilterSourceKind = "list" | "service";

/**
 * Response outcome codes a worker may report. This is the actual response, NOT the policy decision
 * in `allow`/`effect`: an allowed query can still fail to get an answer.
 */
export type DnsEventResponseOutcome =
  | "answered"
  | "denied"
  | "error"
  | "send_failed"
  | "encode_failed"
  | "no_response"
  | "not_processed";

/** Static error codes a worker may report alongside an outcome. */
export type DnsEventResponseError =
  "send_failed" | "encode_failed" | "no_response" | "parse_failed";

/** `unknown` is the null-policy state: not Allowed and not Blocked. */
export type DnsEventEffect = "allow" | "deny" | "unknown";

/** One stored DNS observation. Newer fields may be absent on older rows. */
export interface DnsEventRow {
  /** Unique per household; the dedupe key when paging. */
  event_id: string;
  /** Alias of `observed_at` (identical value). */
  time: string;
  /** Worker-reported occurrence time, RFC 3339. */
  observed_at: string;
  /** Server clock when the observation was stored. */
  received_at: string;
  source: DnsObservationSource;
  /** `null`: the worker could not map the query to an inventory device. No address is returned. */
  device_id: string | null;
  /** Plain inventory label; `null` when `device_id` is null (or the label join found nothing). */
  device_label: string | null;
  /**
   * The household device currently holding `client_addr`, resolved at read time and only when
   * `device_id` is null. It identifies a device, never a person. Absent on older servers.
   */
  address_device_id?: string | null;
  address_device_label?: string | null;
  /** Always `null`: DNS identifies a device, never a person. */
  person_label: string | null;
  evidence: DnsEventEvidence;
  /**
   * The DNS query name. `null` on rows whose name was withheld (e.g. pre-policy rows where
   * `domain`, `query_type` and `allow` are null together): never turn it into a made-up domain.
   */
  domain: string | null;
  /**
   * Policy decision, not answer success or enforcement. `unknown` is the null-policy state; prefer
   * it when present and fall back to `allow`, then unknown, for older rows.
   */
  effect: DnsEventEffect;
  /**
   * `null`: the policy was not evaluated / unknown. Never read as Allowed or Blocked; `effect` takes
   * precedence, and this is the fallback for older rows.
   */
  allow: boolean | null;
  /** Same value as `reason_code`. */
  reason: string;
  reason_code: string;
  policy_revision: number | null;
  correlation_id: string | null;
  /** udp|tcp|dot|doh|doq|dnscrypt|h3|unknown. Kept as a string: the server allowlist can grow. */
  protocol: string;
  /** A|AAAA|CNAME|... (server allowlist). Absent/null on rows that did not report one. */
  query_type?: string | null;
  /** hit|miss|stale|bypass|unknown on the wire; the production worker always sends `unknown`. Never display hit/miss. */
  cache_state: string;
  /** Canonical observed peer IP (at most 45 chars, no port). Not a person or an inventory device. */
  client_addr?: string | null;
  /** Best-effort local DNS/NSS name; not verified device identity. */
  client_hostname?: string | null;
  /** Current server catalog classification; independent of the recorded blocking cause. */
  current_category?:
    | { state: "unknown" }
    | {
        state: "known";
        provenance: {
          key: string;
          classifier_id: string;
          classifier_revision: number;
          entry_id: string;
          basis: "domain" | "safe_url_prefix";
        };
      }
    | null;
  block_category?: string | null;
  block_list_title?: string | null;
  /** DNS response code, integer 0..4095. Absent/null when the worker reported no code. */
  response_rcode?: number | null;
  /** What actually happened to the response. Independent of the policy decision. */
  response_outcome?: DnsEventResponseOutcome | null;
  /** Static error code reported with the outcome. Unknown codes are not a crash. */
  response_error?: DnsEventResponseError | null;
  /** Always null from the production worker. */
  upstream: string | null;
  applied_rule: string | null;
  filter_blocked: boolean;
  filter_source_id: string | null;
  filter_source_kind: DnsEventFilterSourceKind | null;
  denied_alias_target: string | null;
  flags_rd: boolean;
  flags_cd: boolean;
  flags_ra: boolean;
  flags_ad: boolean;
}

/** Store state at read time. The age/count limits come from operator environment config, not UI settings. */
export interface DnsEventsRetention {
  keep_days: number;
  oldest_stored: string | null;
  stored_count: number;
  cap_count: number;
}

export interface DnsEventsResponse {
  rows: DnsEventRow[];
  /** Matching rows in the same snapshot as this page. Between pages live changes are normal. */
  total: number;
  has_more: boolean;
  /** The cursor in cursor mode, the next offset as a string in offset mode, null at the end. */
  next: string | null;
  next_offset: number | null;
  /** Opaque keyset cursor (<= 128 chars, microsecond precision). Present whenever `has_more`. */
  next_cursor: string | null;
  /** Newest `received_at` among retained rows, when the server reports it. Not an online status. */
  last_ingest_at?: string | null;
  /** Offset paging hit the 100000 cap. */
  pagination_limited: boolean;
  /**
   * Conservative "may be incomplete" signal (offset cap reached, or the household count cap is full so
   * earlier matches may have been evicted). Not proof of eviction and not a cause.
   */
  truncated: boolean;
  /** The effective window. Send these back with `cursor` so a moving default "now" never changes the query. */
  from: string;
  to: string;
  observed_only: true;
  sources: DnsObservationSource[];
  unsupported_sources: DnsUnsupportedSource[];
  retention: DnsEventsRetention;
}

/** Per-reporter counters for its current boot. Every value is an integer in 0..2147483647. */
export interface DnsReporterCounters {
  emitted: number;
  sent: number;
  acked: number;
  rejected: number;
  dropped_retry: number;
  lost_queue: number;
  invalid: number;
}

/**
 * One DNS reporter the server currently holds. `report_present` is the only signal of a report;
 * `stale` is meaningful only when a report is present. `last_reporter_report_at` is the SERVER clock,
 * not the worker's own time and not a heartbeat or query activity. The server keeps at most 128 rows.
 */
export interface DnsReporter {
  gateway_id: string;
  boot_id: string | null;
  observed_at: string | null;
  last_accepted_at: string | null;
  last_reporter_report_at: string | null;
  report_present: boolean;
  age_seconds: number | null;
  stale: boolean;
  counters: DnsReporterCounters;
  counters_saturated: boolean;
  prior_run_losses_unknown: boolean;
}

/** `GET /network/households/{hid}/dns/reporters`, granted by network_admin OR network_events. */
export interface DnsReportersResponse {
  server_as_of: string;
  stale_after_seconds: number;
  reporters: DnsReporter[];
  truncated: boolean;
}

/** Client-side filters for the events route. Every field is optional. */
export interface DnsEventsRequest {
  /** Substring of the query name (sent as `domain`; `q` is an alias the client does not use). */
  domain?: string;
  /** Household-wide when omitted. */
  deviceId?: string;
  /** Exact reason code. */
  reason?: string;
  /** `true` = allowed decisions, `false` = denied decisions. */
  allow?: boolean;
  /** Only `dns` exists. */
  source?: DnsObservationSource;
  /** RFC 3339, inclusive. At most 30 days in the past; `to` at most 60 s in the future. */
  from?: string;
  to?: string;
  /** 1..200, default 50. */
  limit?: number;
  /** 0..100000. Mutually exclusive with `cursor`. */
  offset?: number;
  /** Opaque, from a previous response's `next_cursor`. Mutually exclusive with `offset`. */
  cursor?: string;
}

export type DnsStatsWindowId = "1h" | "24h" | "7d" | "30d";

export interface DnsStatsRequest {
  /** Default `24h`. */
  window?: DnsStatsWindowId;
  /** Must be a device assigned in the household. */
  deviceId?: string;
}

export interface DnsNameCount {
  name: string;
  count: number;
}

/** The server returns only the id and a count: no label, and the id is never null here. */
export interface DnsDeviceCount {
  device_id: string;
  count: number;
}

export interface DnsSeriesBucket {
  /** Bucket start, RFC 3339. Includes the requested upper boundary in the final bucket. */
  bucket: string;
  count: number;
  /** Lookups in this bucket that were blocked. Absent on older servers. */
  blocked?: number;
}

export interface DnsStatsResponse {
  window: DnsStatsWindowId;
  window_secs: number;
  /** The REQUESTED window. Use it for chart axes and empty states. */
  window_start: string;
  window_end: string;
  /** Bounds of the retained observation timestamps inside the window; falls back to the requested bounds when empty. Not proof of continuous coverage. */
  actual_window_start: string;
  actual_window_end: string;
  retention_days: number;
  /** Scoped to `device_id` when one was requested. */
  oldest_stored: string | null;
  newest_stored: string | null;
  /** Household-wide. */
  stored_count: number;
  cap_count: number;
  /**
   * Conservative "this window may be incomplete" signal: empty or sparse data, retention, or a full
   * count cap can all set it. Not proof of eviction and not a cause.
   */
  shortened: boolean;
  device_id: string | null;
  total_queries: number;
  allowed: number;
  blocked: number;
  /** Capped at 20. */
  top_domains: DnsNameCount[];
  top_domains_truncated: boolean;
  top_blocked: DnsNameCount[];
  top_blocked_truncated: boolean;
  top_devices: DnsDeviceCount[];
  top_devices_truncated: boolean;
  /** Queries with no mapped device. */
  unknown_device_queries: number;
  /** Unknown-policy lookups, when reported. Separate from `allowed` and `blocked`; never added to them. */
  unknown_decision?: number;
  /** Newest `received_at` among retained rows, when the server reports it. Not a heartbeat. */
  last_ingest_at?: string | null;
  /** Sums to `total_queries`. Empty buckets are real zeros. At most 30 buckets. */
  time_series: DnsSeriesBucket[];
  observed_only: true;
  sources: DnsObservationSource[];
  unsupported_sources: DnsUnsupportedSource[];
}
