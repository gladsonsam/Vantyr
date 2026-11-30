/**
 * Proxy request history and counts (`GET /api/network/households/{hid}/proxy/events` and `/proxy/stats`),
 * from the server's `proxy_events_*` modules. These are retained worker observations: not complete
 * browsing, not active connections, and any person is the worker's own claim, never server-verified.
 */

export type ProxyVisibility = "plain_http" | "inspected_https" | "connect";
export type ProxyIdentityAssurance = "worker_device" | "worker_session";

/** One stored observation. Origin and path only: no query string, body, header or credential. */
export interface ProxyObservationWire {
  event_id: string;
  observed_at: string;
  device_id: string;
  /** The worker's assertion. The server cannot verify it. */
  reported_person_id: string | null;
  identity_assurance: ProxyIdentityAssurance;
  /** Worker-local correlation only. Never a server session or enrollment id. */
  context_id: string | null;
  visibility: ProxyVisibility;
  method: string;
  origin: string;
  path: string;
  allowed: boolean;
  reason_code: string;
  filter_source?: { source_id: string; source_kind: "list" | "service"; revision: number } | null;
  /** Response-head status only: not completion of the body. */
  response_status: number | null;
  policy_revision: number;
}

export interface ProxyEventRowWire {
  /** Immutable row id; the cursor is the last row's id. */
  id: number;
  gateway_id: string;
  worker_instance_id: string;
  received_at: string;
  event: ProxyObservationWire;
}

export interface ProxyHistoryResponse {
  events: ProxyEventRowWire[];
  next_cursor: string | null;
  retention_secs: number;
  retained_event_cap: number;
  /** Always false: history can be incomplete. */
  history_complete: false;
  identity_provenance: "worker_reported_not_server_verified";
}

/** Counts of retained observations, not total browsing. */
export interface ProxyCountsWire {
  observed_requests: number;
  allowed: number;
  denied: number;
  plain_http: number;
  inspected_https: number;
  last_seen: string | null;
}

export interface ProxyStatsResponse {
  counts: ProxyCountsWire;
  retention_secs: number;
  history_complete: false;
  identity_provenance: "worker_reported_not_server_verified";
}

/** Filters. Times are RFC3339, within 30 days, and `to` may not be in the future (omit it for now). */
export interface ProxyHistoryRequest {
  deviceId?: string;
  personId?: string;
  from?: string;
  to?: string;
  /** 1..=200, default 50. */
  limit?: number;
  cursor?: string;
}

export type ProxyStatsRequest = Omit<ProxyHistoryRequest, "limit" | "cursor">;
