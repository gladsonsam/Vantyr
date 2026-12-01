/**
 * DNS management contract (`/api/network/households/{hid}/dns/...`). Config shapes are strict
 * server-side (unknown fields are rejected), so request bodies must be built exactly from these.
 * Provenance strings (publisher, license, evidence) are operator declarations, never verified.
 * The config version is its own counter, unrelated to policy revisions.
 */

export type DnsListFormat = "hosts" | "abp";

export interface DnsSourceMetadata {
  title: string;
  publisher: string;
  /** Operator-declared licence identifier or URL. Never compliance-verified. */
  license: string;
}

export interface DnsSubscriptionSource {
  /** 1..=64 chars of [A-Za-z0-9_-]. */
  id: string;
  /** HTTPS, <= 512 chars, no userinfo/query/fragment. */
  url: string;
  format: DnsListFormat;
  enabled: boolean;
  /** 300..=604800; null/omitted = server default (86400). */
  interval_secs?: number | null;
  /** 3600..=604800; null/omitted = server default (259200). */
  max_stale_secs?: number | null;
  metadata: DnsSourceMetadata;
}

export type DnsServiceDomain = { type: "exact"; value: string } | { type: "suffix"; value: string };

export interface DnsServiceDefinition {
  id: string;
  label: string;
  version: string;
  domains: DnsServiceDomain[];
  source?: string | null;
  evidence?: string | null;
  license?: string | null;
}

export interface DnsServiceCatalog {
  version: string;
  services: DnsServiceDefinition[];
}

/**
 * Response-cache controls. `max_entries` bounds cached responses (0..=65536), not bytes, and says nothing
 * about how many are cached now. A TTL bound of `null` means the resolver default; a bound is 1..=86400
 * seconds and a minimum may not exceed its maximum. Defaults: enabled, 4096 entries, every bound null.
 */
export interface DnsCacheSettings {
  dnssec?: boolean;
  enabled: boolean;
  max_entries: number;
  positive_min_ttl_secs: number | null;
  positive_max_ttl_secs: number | null;
  negative_min_ttl_secs: number | null;
  negative_max_ttl_secs: number | null;
}

/**
 * What a blocked name is answered with. A sinkhole needs at least one literal address of the matching
 * family and a TTL of 1..=86400 seconds (default 60). The default mode is `nxdomain`.
 */
export type DnsDenySettings =
  | { mode: "nxdomain" }
  | { mode: "refused" }
  | { mode: "sinkhole"; ipv4: string | null; ipv6: string | null; ttl_secs: number };

/** YouTube Restricted Mode on the one current wire contract; these are the only accepted values. */
export type DnsSafeSearchYouTube = "off" | "moderate" | "strict";

/**
 * Managed global provider switches. `enabled` is required: an explicit `enabled: false` is a managed
 * off policy, distinct from omitting `safe_search` entirely (unmanaged). `google` and `bing` default
 * false and `youtube` defaults to "off". Provider addresses and domains are never sent here; they
 * come from the worker's maintained catalog.
 */
export interface DnsSafeSearchSettings {
  enabled: boolean;
  google?: boolean;
  bing?: boolean;
  youtube?: DnsSafeSearchYouTube;
}

/** The only runtime settings the server manages. Replaced as a whole, never patched field by field. */
export type DnsLocalRecord =
  | { type: "a" | "aaaa"; name: string; ttl: number; addr: string }
  | { type: "cname"; name: string; ttl: number; target: string };

export type DnsEncryptedUpstream =
  | {
      scheme: "dot" | "doq";
      bootstrap: string;
      port: number | null;
      server_name: string;
      ca_pem: string | null;
    }
  | {
      scheme: "doh" | "h3";
      bootstrap: string;
      port: number | null;
      server_name: string;
      path: string;
      ca_pem: string | null;
    };
export type DnsUpstreamGroup =
  | { mode: "default" }
  | { mode: "plain"; upstreams: string[] }
  | { mode: "encrypted"; upstreams: DnsEncryptedUpstream[] };
export interface DnsUpstreamSettings {
  primary: DnsUpstreamGroup;
  fallback: DnsUpstreamGroup | null;
  routes: { suffix: string; target: DnsUpstreamGroup }[];
  strategy: "query_statistics" | "user_provided_order" | "round_robin";
  concurrency: number;
}

export interface DnsAccessSettings {
  clients: { allowed_clients: string[]; blocked_clients: string[] };
  rate_limit: { enabled: boolean; queries_per_second: number; burst: number };
  limit_exemptions: string[];
  refuse_any: boolean;
}

export interface DnsDeviceSettings {
  client_addresses: string[] | null;
  upstream_settings: DnsUpstreamSettings | null;
  filtering_enabled: boolean;
  log_queries: boolean;
  safe_search: DnsSafeSearchSettings | null;
}
export interface DnsAnswerSettings {
  edns_client_subnet?: string | null;
  disable_ipv6: boolean;
  use_hosts_file: boolean;
  bogus_nxdomain_ips: string[];
}
export interface DnsRuntimeSettings {
  answer_settings?: DnsAnswerSettings;
  custom_rules?: string;
  device_dns?: Record<string, DnsDeviceSettings>;
  access_settings?: DnsAccessSettings;
  upstream_settings?: DnsUpstreamSettings;
  local_records?: DnsLocalRecord[];
  cache: DnsCacheSettings;
  deny: DnsDenySettings;
  /** Genuinely optional: omitted means unmanaged, not an explicit off. Carry it unchanged on cache/deny edits. */
  safe_search?: DnsSafeSearchSettings;
  /**
   * Optional managed per-device policies, keyed by the UUID string of an EXISTING operator device. An
   * entry replaces that device's whole provider policy, including its `enabled` switch. Omitted means
   * no device is managed. Carry the saved map unchanged on cache/deny edits; no device, identity,
   * address, profile or allow rule is created from it here.
   */
  device_safe_search?: Record<string, DnsSafeSearchSettings>;
  /**
   * Optional snippet for the fixed block page, an ordinary HTTP page shown only when blocked names are
   * sent to a Vantyr page. Absent means unmanaged. The server stores its own canonical form (structural
   * text tags only, at most 4096 bytes) and returns that, so what you read back may differ from what
   * you sent. Whole-runtime saves must carry the live value or they erase it.
   */
  block_page_html?: string;
}

/** The one desired config shape; `runtime` is required. */
export interface DnsManagementConfig {
  sources: DnsSubscriptionSource[];
  catalog: DnsServiceCatalog | null;
  selected_services: string[];
  runtime: DnsRuntimeSettings;
}

export interface DnsDesiredView {
  config_version: number;
  body_sha256: string;
  config: DnsManagementConfig;
  created_at: string;
  updated_at: string;
  updated_by: string | null;
}

export interface DnsDeliveryView {
  gateway_id: string;
  delivered_version: number | null;
  delivered_sha256: string | null;
  delivered_at: string | null;
  reported_version: number | null;
  reported_sha256: string | null;
  reported_at: string | null;
  status_received_at: string | null;
}

/** What the server supports. `worker_consumer: "opt_in"` is not evidence of installation or verification. */
export interface DnsSupportedView {
  diagnostics?: boolean;
  access_settings?: boolean;
  upstream_settings?: boolean;
  local_records?: boolean;
  scheduled_fetch: boolean;
  manual_refresh: boolean;
  service_blocking: string;
  worker_consumer: string;
  safe_search: boolean;
  /**
   * Additive gating for the dedicated per-device operations. Typed for the contract only: this slice
   * adds no per-device control and does not change what `safe_search` means.
   */
  device_safe_search?: boolean;
  device_dns?: boolean;
  custom_rules?: boolean;
  answer_settings?: boolean;
  dnssec?: boolean;
  statistics: boolean;
  serve_stale: boolean;
  /** Cache enable, size and TTL bounds. */
  cache_ttl_controls: boolean;
  /** Blocked-name response mode and its TTL. */
  response_mode_controls: boolean;
  /** Queueing a cache clear. It does not prove a cache was cleared. */
  cache_clear: boolean;
  rate_limit: boolean;
  retention_controls: boolean;
  verified: boolean;
}

/** `desired: null` means nothing has been saved yet (not "unavailable"). */
export interface DnsManagementView {
  desired: DnsDesiredView | null;
  delivery: DnsDeliveryView[];
  supported: DnsSupportedView;
}

export interface DnsManagementPatchResult extends DnsManagementView {
  /** false for a no-op: no new config version was created. */
  changed: boolean;
}

/** Omitted keeps; `null` clears ONLY `interval_secs` / `max_stale_secs`; other fields are concrete. */
export interface DnsSourcePatch {
  url?: string;
  format?: DnsListFormat;
  enabled?: boolean;
  interval_secs?: number | null;
  max_stale_secs?: number | null;
  metadata?: DnsSourceMetadata;
}

export type DnsOperation =
  | { op: "add_list"; source: DnsSubscriptionSource }
  | { op: "remove_list"; id: string }
  | { op: "set_list"; id: string; patch: DnsSourcePatch }
  | { op: "set_catalog"; catalog: DnsServiceCatalog }
  | { op: "select_services"; ids: string[] }
  | { op: "set_runtime_settings"; runtime: DnsRuntimeSettings }
  | { op: "reset_runtime_settings" }
  /** Replaces only the managed global SafeSearch policy; everything else is preserved verbatim. */
  | { op: "set_safe_search"; safe_search: DnsSafeSearchSettings }
  /** Stops managing global SafeSearch; the worker restores its own captured local baseline. */
  | { op: "reset_safe_search" }
  /**
   * Replaces one EXISTING inventory device's whole provider policy. `device_id` is that device's UUID
   * from this household's inventory, never a typed address, person or invented device. The server
   * validates every key of the FINAL desired map against inventory; other device entries, the global
   * policy, cache, deny, lists and catalog are preserved verbatim.
   */
  | { op: "set_device_safe_search"; device_id: string; safe_search: DnsSafeSearchSettings }
  /**
   * Removes one managed device entry. The worker restores that device's captured local policy, or
   * inherits when no local baseline was captured. Only the remaining keys are inventory-checked, so
   * a stale/deleted target can be removed.
   */
  | { op: "reset_device_safe_search"; device_id: string }
  | { op: "set_block_page_html"; html: string }
  | { op: "reset_block_page_html" }
  | { op: "set_local_records"; records: DnsLocalRecord[] }
  | { op: "reset_local_records" }
  | { op: "set_upstreams"; settings: DnsUpstreamSettings }
  | { op: "reset_upstreams" }
  | { op: "set_access"; settings: DnsAccessSettings }
  | { op: "reset_access" }
  | { op: "set_device_dns"; device_id: string; settings: DnsDeviceSettings }
  | { op: "reset_device_dns"; device_id: string }
  | { op: "set_custom_rules"; rules: string }
  | { op: "reset_custom_rules" }
  | { op: "set_answers"; settings: DnsAnswerSettings }
  | { op: "reset_answers" };

export interface DnsManagementPatchBody {
  /** 0 creates version 1; otherwise must equal the stored version (409 when stale). */
  expected_config_version: number;
  operations: DnsOperation[];
}

export interface DnsRefreshResult {
  source_id: string;
  refresh_seq: number;
  config_version: number;
  expires_at: string;
  /** false when an unexpired request for the same source already existed. */
  created: boolean;
  cooldown_secs: number;
}

export interface DnsCacheClearBody {
  /** Must equal the saved config version (409 `expected_config_version is stale; …` otherwise). */
  expected_config_version: number;
}

/**
 * A queued cache clear. Within the 60 second cooldown the existing token comes back with
 * `created: false`, possibly for an earlier `config_version`; poll status for exactly this
 * `clear_seq` and `config_version`.
 */
export interface DnsCacheClearResult {
  clear_seq: number;
  config_version: number;
  expires_at: string;
  created: boolean;
  cooldown_secs: number;
}

/** One gateway's view of a cache clear. Each timestamp is separate evidence; `null` is no evidence. */
export interface DnsCacheClearView {
  clear_seq: number;
  config_version: number;
  requested_at: string;
  expires_at: string;
  delivered_at: string | null;
  attempted_at: string | null;
  acked_at: string | null;
}

const DNS_DOWNLOAD_STATES = [
  "never_fetched",
  "fresh",
  "stale",
  "disabled",
  "failed_with_last_good",
  "unavailable",
  "quarantined",
] as const;
export type DnsDownloadState = (typeof DNS_DOWNLOAD_STATES)[number];

export interface DnsSourceStatus {
  id: string;
  download: DnsDownloadState;
  checked_at: string | null;
  fetched_at: string | null;
  content_changed_at: string | null;
  next_due_at: string | null;
  stale: boolean;
  failure_count: number;
  cooldown_until: string | null;
  last_error: string | null;
  bytes: number;
  rule_count: number | null;
  downloaded_sha256: string | null;
}

export interface DnsAppliedView {
  config_version: number;
  body_sha256: string;
  generation: number;
  filter_generation: number;
  filter_identity: string;
  applied_at: string | null;
  last_error: string | null;
}

export interface DnsReportedStatus {
  config_version: number;
  body_sha256: string;
  report_id: string;
  reported_at: string;
  received_at: string;
  /** null = delivered but never applied. */
  applied: DnsAppliedView | null;
  sources: DnsSourceStatus[];
}

export interface DnsGatewayStatus {
  gateway_id: string;
  delivered_version?: number | null;
  reported_version?: number | null;
  /** null = no report from this gateway. */
  status: DnsReportedStatus | null;
  /** The latest clear for this gateway; omitted when there is none. */
  cache_clear?: DnsCacheClearView | null;
}

export interface DnsStatusView {
  desired_version: number | null;
  gateways: DnsGatewayStatus[];
}

export interface DnsBlockingList {
  id: string;
  title: string;
  description: string;
  category: "mixed" | "adult" | "gambling" | "security";
  category_label: string;
  homepage: string;
  license_url: string;
  recommended: boolean;
  source: DnsSubscriptionSource;
}
export interface DnsBlockingCatalog {
  version: string;
  recommended_ids: string[];
  lists: DnsBlockingList[];
}

export interface DnsDiagnosticResult {
  id: string;
  state: "pending" | "complete" | "expired";
  name?: string;
  gateway_id?: string;
  expires_at: string;
  record_type?: string;
  target?: "gateway" | "upstream";
  result?: {
    id: string;
    outcome: "answered" | "timed_out" | "failed";
    response_code: string | null;
    answers: string[];
    elapsed_ms: number;
    bundle_generation: number | null;
    truncated: boolean;
  } | null;
}

export interface DnsPrivacyView {
  version: number;
  keep_days: number;
  max_queries: number;
  max_keep_days: number;
  max_query_limit: number;
}
