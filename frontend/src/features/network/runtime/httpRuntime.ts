import { api, isDnsEventsParamError } from "@/api";
import {
  sanitizeDnsAllow,
  sanitizeDnsClientAddress,
  sanitizeDnsCount,
  sanitizeDnsEffect,
  sanitizeDnsError,
  sanitizeDnsName,
  sanitizeDnsOutcome,
  sanitizeDnsRcode,
  sanitizeDnsTimestamp,
} from "@/api/dnsEventsValidation";
import type {
  DnsEventRow,
  DnsEventsRequest,
  DnsEventsResponse,
  DnsStatsRequest,
  DnsStatsResponse,
} from "@/api/types";
import { UNLABELLED_DEVICE, UNRECOGNISED_DEVICE } from "@/features/network/activity/evidenceLib";
import { unavailableRuntime, type NetworkRuntimeSource } from "./NetworkRuntimeSource";
import type {
  Availability,
  IssuedProxyCredential,
  ProxyCounts,
  ProxyHistoryPage,
  ProxyHistoryQuery,
  IssueProxyCredentialInput,
  ProxyAccessView,
  DnsStats,
  DnsStatsQuery,
  EventsPage,
  EventsQuery,
  EventDecision,
  EventSource,
  NetworkEvent,
} from "./types";

/** The server only offers new sign-ins while someone is signed in through a linked account. */
const NO_LINKED_SIGN_IN =
  "To add a sign-in, someone at home must first sign in to Vantyr with a linked account.";

/** The most rows one request may ask for (the server rejects more). */
const MAX_LIMIT = 200;

const unavailable = (reason: string): Availability<never> => ({ state: "unavailable", reason });

/**
 * A runtime cursor carries the server's keyset cursor AND the exact window the first page returned, so
 * "Load more" never moves with the clock. It is opaque to callers.
 */
function encodeCursor(next: string, from: string, to: string): string {
  return JSON.stringify([next, from, to]);
}

function decodeCursor(raw: string): { cursor: string; from: string; to: string } | null {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (
      Array.isArray(parsed) &&
      parsed.length === 3 &&
      parsed.every((part) => typeof part === "string")
    ) {
      return { cursor: parsed[0], from: parsed[1], to: parsed[2] };
    }
  } catch {
    // fall through
  }
  return null;
}

function mapDnsEvent(row: DnsEventRow): NetworkEvent {
  // `domain` is the only query-name field on the wire; null stays "not recorded", never invented.
  const subject = sanitizeDnsName(row.domain) ?? "";
  // Prefer the wire effect. An explicit "unknown" (null policy) is never Allowed or Blocked;
  // fall back to a real boolean allow only when no effect was reported, then to unknown.
  const effect = sanitizeDnsEffect(row.effect);
  const allow = sanitizeDnsAllow(row.allow);
  const decision: EventDecision =
    effect === "unknown"
      ? "unknown"
      : (effect ?? (allow === undefined ? "unknown" : allow ? "allow" : "deny"));
  const clientAddress = sanitizeDnsClientAddress(row.client_addr);
  const deviceId = row.device_id ?? row.address_device_id ?? null;
  const deviceLabel = row.device_id === null ? row.address_device_label : row.device_label;
  const responseRcode = sanitizeDnsRcode(row.response_rcode);
  const responseOutcome = sanitizeDnsOutcome(row.response_outcome);
  const responseError = sanitizeDnsError(row.response_error);
  const category = row.current_category;
  const provenance = category?.state === "known" ? category.provenance : undefined;
  const categoryKey = sanitizeDnsName(provenance?.key);
  const classifierId = sanitizeDnsName(provenance?.classifier_id);
  const revision = provenance?.classifier_revision;
  const currentCategory =
    subject && categoryKey && classifierId && Number.isSafeInteger(revision) && revision! > 0
      ? { key: categoryKey, classifierId, revision: revision! }
      : undefined;
  return {
    id: row.event_id,
    at: row.observed_at,
    source: "dns",
    deviceId,
    deviceLabel: deviceId === null ? UNRECOGNISED_DEVICE : (deviceLabel ?? UNLABELLED_DEVICE),
    personLabel: null,
    // DNS identifies a device, never a person: even `person_label` is ignored.
    evidence: "observed",
    subject,
    // Kept in step with `decision` for consumers that still read the legacy effect field.
    effect: decision,
    decision,
    reason: row.reason_code,
    revision: row.policy_revision,
    correlationId: row.correlation_id,
    observations: 1,
    dns: {
      ...(currentCategory ? { currentCategory } : {}),
      receivedAt: row.received_at,
      queryType: sanitizeDnsName(row.query_type) ?? "",
      protocol: row.protocol,
      appliedRule: row.applied_rule,
      filterBlocked: row.filter_blocked,
      filterSourceId: row.filter_source_id,
      filterSourceKind: row.filter_source_kind,
      deniedAliasTarget: row.denied_alias_target,
      ...(clientAddress ? { clientAddress } : {}),
      ...(sanitizeDnsName(row.block_category)
        ? { blockCategory: sanitizeDnsName(row.block_category)! }
        : {}),
      ...(sanitizeDnsName(row.block_list_title)
        ? { blockListTitle: sanitizeDnsName(row.block_list_title)! }
        : {}),
      ...(sanitizeDnsName(row.client_hostname)
        ? { clientHostname: sanitizeDnsName(row.client_hostname)! }
        : {}),
      ...(responseRcode !== undefined ? { responseRcode } : {}),
      ...(responseOutcome ? { responseOutcome } : {}),
      ...(responseError ? { responseError } : {}),
    },
  };
}

const knownSources = (list: string[]): EventSource[] =>
  list.filter((s): s is EventSource => s === "dns" || s === "proxy" || s === "agent");

function mapEventsPage(res: DnsEventsResponse): EventsPage {
  const lastIngestAt = sanitizeDnsTimestamp(res.last_ingest_at);
  return {
    events: dedupe(res.rows.map(mapDnsEvent)),
    // By-host grouping does not exist on the server, and proxy/agent are listed as unsupported.
    capabilities: {
      sources: knownSources(res.sources),
      grouping: ["raw"],
      unrecognisedFilter: false,
    },
    total: res.total,
    hasMore: res.has_more && res.next_cursor !== null,
    nextCursor: res.next_cursor === null ? null : encodeCursor(res.next_cursor, res.from, res.to),
    retention: {
      keepDays: res.retention.keep_days,
      oldestStoredAt: res.retention.oldest_stored,
      storedCount: res.retention.stored_count,
      capCount: res.retention.cap_count,
    },
    truncated: res.truncated,
    paginationLimited: res.pagination_limited,
    observedOnly: res.observed_only,
    ...(lastIngestAt ? { lastIngestAt } : {}),
  };
}

function dedupe(events: NetworkEvent[]): NetworkEvent[] {
  const seen = new Set<string>();
  return events.filter((e) => (seen.has(e.id) ? false : (seen.add(e.id), true)));
}

function toRequest(q: EventsQuery): DnsEventsRequest {
  const decision = q.decision && q.decision !== "all" ? q.decision : undefined;
  const cursor = q.cursor ? decodeCursor(q.cursor) : null;
  const search = q.search?.trim();
  const request: DnsEventsRequest = {
    limit: Math.min(Math.max(1, Math.trunc(q.limit)), MAX_LIMIT),
    source: "dns",
  };
  if (search) request.domain = search;
  if (q.deviceId) request.deviceId = q.deviceId;
  if (decision) request.allow = decision === "allow";
  if (cursor) {
    // The window is fixed by the first page; the caller's own from/to are ignored on later pages.
    request.cursor = cursor.cursor;
    request.from = cursor.from;
    request.to = cursor.to;
  } else {
    if (q.from) request.from = q.from;
    if (q.to) request.to = q.to;
  }
  return request;
}

const RANGE_WINDOW = { "24h": "24h", "7d": "7d", "30d": "30d" } as const;

function mapDnsStats(res: DnsStatsResponse, requested: DnsStatsQuery["range"]): DnsStats {
  const lastIngestAt = sanitizeDnsTimestamp(res.last_ingest_at);
  const unknownDecisions = sanitizeDnsCount(res.unknown_decision);
  return {
    observations: res.total_queries,
    blockedObservations: res.blocked,
    window: {
      requested,
      actualStart: res.actual_window_start,
      actualEnd: res.actual_window_end,
      retainedDays: res.retention_days,
      // Conservative "may be incomplete", never proof of eviction or of its cause.
      shortened: res.shortened,
      limitedBy: res.shortened ? "unknown" : "none",
      requestedStart: res.window_start,
      requestedEnd: res.window_end,
    },
    series: res.time_series.map((b) => {
      const blocked = sanitizeDnsCount(b.blocked);
      return { at: b.bucket, total: b.count, ...(blocked === undefined ? {} : { blocked }) };
    }),
    topDomains: res.top_domains.map((d) => ({ domain: d.name, count: d.count })),
    topBlocked: res.top_blocked.map((d) => ({ domain: d.name, count: d.count })),
    allowed: res.allowed,
    unknownDeviceQueries: res.unknown_device_queries,
    topDevices: res.top_devices.map((d) => ({ deviceId: d.device_id, count: d.count })),
    ...(lastIngestAt ? { lastIngestAt } : {}),
    ...(unknownDecisions !== undefined ? { unknownDecisions } : {}),
    topTruncated: {
      domains: res.top_domains_truncated,
      blocked: res.top_blocked_truncated,
      devices: res.top_devices_truncated,
    },
    retention: {
      keepDays: res.retention_days,
      oldestStoredAt: res.oldest_stored,
      newestStoredAt: res.newest_stored,
      storedCount: res.stored_count,
      capCount: res.cap_count,
    },
  };
}

/**
 * The production runtime for one household. Real server APIs back DNS events, DNS statistics and the
 * proxy sign-in lifecycle (credentials, sessions, revoke); every other method stays "unavailable".
 * Nothing here is invented: no cache hit/miss, no person from DNS, no proxy listener, inspection or
 * history, and proxy coverage stays unverified. A reported peer address is shown only as such, never
 * as a person or a device identity.
 */
export function createHttpRuntime(householdId: string): NetworkRuntimeSource {
  async function events(q: EventsQuery): Promise<Availability<EventsPage>> {
    // The server cannot filter on "no device": never filter an incomplete page on the client.
    if (q.unrecognisedDevices) {
      return unavailable("Filtering to unrecognised devices isn’t available for DNS observations.");
    }
    const unsupported =
      (q.source && q.source !== "all" && q.source !== "dns") || q.grouping === "by_host";
    try {
      if (unsupported) {
        // One row, only to learn capabilities and retention. No rows are shown and no count is claimed:
        // an unsupported source is not "no activity".
        const res = await api.dnsEvents(householdId, { limit: 1, source: "dns" });
        return {
          state: "ready",
          data: {
            ...mapEventsPage(res),
            events: [],
            total: null,
            hasMore: false,
            nextCursor: null,
          },
        };
      }
      return {
        state: "ready",
        data: mapEventsPage(await api.dnsEvents(householdId, toRequest(q))),
      };
    } catch (error) {
      if (isDnsEventsParamError(error)) return unavailable(error.message);
      throw error;
    }
  }

  async function dnsStats(q: DnsStatsQuery): Promise<Availability<DnsStats>> {
    const requested = q.range;
    const request: DnsStatsRequest = { window: RANGE_WINDOW[requested] };
    if (q.deviceId) request.deviceId = q.deviceId;
    try {
      return {
        state: "ready",
        data: mapDnsStats(await api.dnsStats(householdId, request), requested),
      };
    } catch (error) {
      if (isDnsEventsParamError(error)) return unavailable(error.message);
      throw error;
    }
  }

  const ready = <T>(data: T): Availability<T> => ({ state: "ready", data });

  /** Proxy sign-in credentials and sessions. Evidence stays "proxy sign-in", nothing stronger. */
  async function proxyAccess(): Promise<Availability<ProxyAccessView>> {
    const res = await api.proxyAccess(householdId);
    return ready({
      credentials: res.credentials,
      sessions: res.sessions.map((s) => ({ ...s, evidence: "proxy sign-in" as const })),
      enrollment: res.enrollment.available
        ? { available: true }
        : { available: false, reason: NO_LINKED_SIGN_IN },
    });
  }

  async function issueProxyCredential(
    input: IssueProxyCredentialInput,
  ): Promise<Availability<IssuedProxyCredential>> {
    const res = await api.proxyCredentialIssue(householdId, {
      person_id: input.personId,
      device_id: input.deviceId,
      label: input.label,
      expires_in_hours: input.expiresInHours,
    });
    return ready({ credential: res.credential, secret: res.secret });
  }

  async function proxyHistory(q: ProxyHistoryQuery): Promise<Availability<ProxyHistoryPage>> {
    const res = await api.proxyHistory(householdId, {
      deviceId: q.deviceId,
      personId: q.personId,
      from: q.from,
      to: q.to,
      limit: Math.min(Math.max(1, Math.trunc(q.limit)), MAX_LIMIT),
      cursor: q.cursor,
    });
    return ready({
      events: res.events.map((row) => ({
        id: String(row.id),
        observedAt: row.event.observed_at,
        receivedAt: row.received_at,
        deviceId: row.event.device_id,
        reportedPersonId: row.event.reported_person_id,
        identityAssurance: row.event.identity_assurance,
        visibility: row.event.visibility,
        method: row.event.method,
        origin: row.event.origin,
        path: row.event.path,
        allowed: row.event.allowed,
        reasonCode: row.event.reason_code,
        ...(row.event.filter_source
          ? {
              filterSource: {
                sourceId: row.event.filter_source.source_id,
                sourceKind: row.event.filter_source.source_kind,
                revision: row.event.filter_source.revision,
              },
            }
          : {}),
        responseStatus: row.event.response_status,
        policyRevision: row.event.policy_revision,
      })),
      nextCursor: res.next_cursor,
      retentionSecs: res.retention_secs,
      retainedEventCap: res.retained_event_cap,
    });
  }

  async function proxyCounts(
    q: Omit<ProxyHistoryQuery, "cursor" | "limit">,
  ): Promise<Availability<ProxyCounts>> {
    const res = await api.proxyCounts(householdId, q);
    return ready({
      observedRequests: res.counts.observed_requests,
      allowed: res.counts.allowed,
      denied: res.counts.denied,
      plainHttp: res.counts.plain_http,
      inspectedHttps: res.counts.inspected_https,
      lastSeen: res.counts.last_seen,
      retentionSecs: res.retention_secs,
    });
  }

  async function revokeProxyCredential(id: string) {
    await api.proxyCredentialRevoke(householdId, id);
    return proxyAccess();
  }

  async function endProxySession(id: string) {
    await api.proxySessionEnd(householdId, id);
    return proxyAccess();
  }

  async function revokeAllForPerson(personId: string) {
    await api.proxyCredentialsRevokeAll(householdId, personId);
    return proxyAccess();
  }

  return {
    ...unavailableRuntime,
    scope: `http:${householdId}`,
    events,
    dnsStats,
    proxyAccess,
    proxyHistory,
    proxyCounts,
    issueProxyCredential,
    revokeProxyCredential,
    endProxySession,
    revokeAllForPerson,
  };
}
