import {
  ApiError,
  applyDnsOperations,
  defaultDnsRuntime,
  validateDnsOperations,
  type ApiClient,
} from "@/api";
import type {
  DnsCacheClearResult,
  DnsBlockingCatalog,
  DnsCacheClearView,
  DnsDesiredView,
  DnsManagementConfig,
  DnsManagementPatchBody,
  DnsManagementView,
  DnsOperation,
  DnsRefreshResult,
  DnsSourceStatus,
  DnsStatusView,
  DnsSubscriptionSource,
} from "@/api/types";
import { asRecord } from "./helpers";

const GATEWAY = "gw-demo-dns";
const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
const ahead = (minutes: number) => new Date(Date.now() + minutes * 60_000).toISOString();
const REFRESH_COOLDOWN_SECS = 60;
const CLEAR_COOLDOWN_SECS = 60;
const CLEAR_TOKEN_SECS = 600;
/** The server's exact stale compare-and-set message. */
const STALE_MESSAGE = "expected_config_version is stale; reload the desired config";

/** Stable fake digest (not cryptographic): 64 lowercase hex chars derived from the config JSON. */
function fakeDigest(value: unknown): string {
  const text = JSON.stringify(value);
  let out = "";
  for (let round = 0; out.length < 64; round++) {
    let h = 2166136261 ^ round;
    for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 16777619);
    out += (h >>> 0).toString(16).padStart(8, "0");
  }
  return out.slice(0, 64);
}

/** A source with defaults made explicit, so an omitted interval equals a null one. */
function canonicalSource(s: DnsSubscriptionSource): string {
  return JSON.stringify({
    id: s.id,
    url: s.url,
    format: s.format,
    enabled: s.enabled,
    interval_secs: s.interval_secs ?? null,
    max_stale_secs: s.max_stale_secs ?? null,
    metadata: {
      title: s.metadata.title,
      publisher: s.metadata.publisher,
      license: s.metadata.license,
    },
  });
}

/** In-memory DNS management for the demo gateway: seeded with a config the gateway already runs. */
export function demoDnsManagementApi(): Partial<ApiClient> {
  const seedConfig: DnsManagementConfig = {
    sources: [
      {
        id: "ads-basic",
        url: "https://lists.example.org/hosts.txt",
        format: "hosts",
        enabled: true,
        interval_secs: null,
        max_stale_secs: null,
        metadata: { title: "Example ads list", publisher: "Example Org", license: "CC0-1.0" },
      },
      {
        id: "trackers",
        url: "https://lists.example.org/trackers.txt",
        format: "abp",
        enabled: true,
        interval_secs: 43_200,
        max_stale_secs: null,
        metadata: { title: "Example tracker list", publisher: "Example Org", license: "CC0-1.0" },
      },
    ],
    catalog: {
      version: "2026-11-01",
      services: [
        {
          id: "video-site",
          label: "Video site",
          version: "1",
          domains: [{ type: "suffix", value: "video.example" }],
          source: "Operator-declared",
        },
        {
          id: "chat-app",
          label: "Chat app",
          version: "1",
          domains: [{ type: "exact", value: "chat.example" }],
          source: "Operator-declared",
        },
      ],
    },
    selected_services: ["video-site"],
    runtime: {
      ...defaultDnsRuntime(),
      cache: {
        ...defaultDnsRuntime().cache,
        max_entries: 2048,
        positive_max_ttl_secs: 3_600,
        negative_max_ttl_secs: 300,
      },
      // A managed global policy so demo cache edits must carry it and a whole reset must clear it.
      safe_search: { enabled: true, google: true, bing: true, youtube: "strict" },
    },
  };

  let desired: DnsDesiredView = {
    config_version: 3,
    body_sha256: fakeDigest(seedConfig),
    config: seedConfig,
    created_at: ago(60 * 24 * 10),
    updated_at: ago(60 * 3),
    updated_by: "demo-user-admin",
  };

  /** The gateway runs a saved change a few seconds later, like a real one. */
  let running = desired;
  function runningConfig(): DnsDesiredView {
    if (Date.now() - Date.parse(desired.updated_at) > 4_000) running = desired;
    return running;
  }
  const sourceStatus: Record<string, DnsSourceStatus> = {
    "ads-basic": {
      id: "ads-basic",
      download: "fresh",
      checked_at: ago(5),
      fetched_at: ago(5),
      content_changed_at: ago(60 * 26),
      next_due_at: ahead(23 * 60),
      stale: false,
      failure_count: 0,
      cooldown_until: null,
      last_error: null,
      bytes: 1_258_291,
      rule_count: 48_210,
      downloaded_sha256: fakeDigest("ads-basic-body"),
    },
    trackers: {
      id: "trackers",
      download: "failed_with_last_good",
      checked_at: ago(12),
      fetched_at: ago(60 * 9),
      content_changed_at: ago(60 * 40),
      next_due_at: ahead(30),
      stale: false,
      failure_count: 3,
      cooldown_until: ahead(30),
      last_error: "response for source trackers exceeded the 8 MiB byte limit (9437184 bytes)",
      bytes: 412_160,
      rule_count: 9_870,
      downloaded_sha256: fakeDigest("trackers-body"),
    },
  };

  const refreshes = new Map<
    string,
    { seq: number; createdAtMs: number; configVersion: number; expiresAt: string }
  >();
  let refreshSeq = 40;
  let clearSeq = 7;
  /** The latest queued clear. Delivery, attempt and acknowledgement are simulated from elapsed time. */
  let clear: { seq: number; createdAtMs: number; configVersion: number } | null = null;

  /** The demo gateway receives the clear after 5s, attempts it at 10s and acknowledges at 15s. */
  function clearView(): DnsCacheClearView | null {
    if (!clear) return null;
    const elapsed = Date.now() - clear.createdAtMs;
    const at = (secs: number) =>
      elapsed >= secs * 1000 ? new Date(clear!.createdAtMs + secs * 1000).toISOString() : null;
    return {
      clear_seq: clear.seq,
      config_version: clear.configVersion,
      requested_at: new Date(clear.createdAtMs).toISOString(),
      expires_at: new Date(clear.createdAtMs + CLEAR_TOKEN_SECS * 1000).toISOString(),
      delivered_at: at(5),
      attempted_at: at(10),
      acked_at: at(15),
    };
  }

  function view(): DnsManagementView {
    const applied = runningConfig();
    return {
      desired: structuredClone(desired),
      delivery: [
        {
          gateway_id: GATEWAY,
          delivered_version: applied.config_version,
          delivered_sha256: applied.body_sha256,
          delivered_at: ago(60 * 2),
          reported_version: applied.config_version,
          reported_sha256: applied.body_sha256,
          reported_at: ago(0),
          status_received_at: ago(0),
        },
      ],
      supported: {
        upstream_settings: true,
        access_settings: true,
        device_dns: true,
        custom_rules: true,
        answer_settings: true,
        dnssec: true,
        local_records: true,
        scheduled_fetch: true,
        manual_refresh: true,
        service_blocking: "dns_domains",
        worker_consumer: "opt_in",
        safe_search: true,
        // No demo device has a real inventory UUID (ids are opaque dev-* values), and no worker is
        // simulated, so the managed per-device control stays honestly unavailable here.
        device_safe_search: false,
        statistics: false,
        serve_stale: false,
        cache_ttl_controls: true,
        response_mode_controls: true,
        cache_clear: true,
        rate_limit: false,
        retention_controls: true,
        verified: false,
      },
    };
  }

  function status(): DnsStatusView {
    const sources = desired.config.sources.map(
      (s): DnsSourceStatus =>
        sourceStatus[s.id] ?? {
          id: s.id,
          download: "never_fetched",
          checked_at: null,
          fetched_at: null,
          content_changed_at: null,
          next_due_at: null,
          stale: false,
          failure_count: 0,
          cooldown_until: null,
          last_error: null,
          bytes: 0,
          rule_count: null,
          downloaded_sha256: null,
        },
    );
    const applied = runningConfig();
    return {
      desired_version: desired.config_version,
      gateways: [
        {
          gateway_id: GATEWAY,
          delivered_version: applied.config_version,
          reported_version: applied.config_version,
          status: {
            config_version: applied.config_version,
            body_sha256: applied.body_sha256,
            report_id: "5f0c2d7e-1b3a-4c55-9a0e-7d1f4e2b8c10",
            reported_at: ago(0),
            received_at: ago(0),
            applied: {
              config_version: applied.config_version,
              body_sha256: applied.body_sha256,
              generation: 12,
              filter_generation: 7,
              filter_identity: fakeDigest("filter-7").slice(0, 32),
              applied_at: ago(20),
              last_error: null,
            },
            sources: structuredClone(sources),
          },
          cache_clear: clearView(),
        },
      ],
    };
  }

  let privacy = {
    version: 0,
    keep_days: 7,
    max_queries: 1_000_000,
    max_keep_days: 30,
    max_query_limit: 2_000_000,
  };
  return {
    dnsPrivacy: async () => structuredClone(privacy),
    dnsPrivacySave: async (_household, body) => {
      if (body.expected_version !== privacy.version)
        throw new ApiError("DNS retention changed elsewhere; reload and try again", 409);
      if (
        body.keep_days < 1 ||
        body.keep_days > privacy.max_keep_days ||
        body.max_queries < 1 ||
        body.max_queries > privacy.max_query_limit
      )
        throw new ApiError("Choose retention within the server limits", 400);
      privacy = {
        ...privacy,
        version: privacy.version + 1,
        keep_days: body.keep_days,
        max_queries: body.max_queries,
      };
      return structuredClone(privacy);
    },
    dnsDiagnosticCreate: async () => {
      throw new Error("DNS checks need a connected gateway; this is a demo.");
    },
    dnsDiagnostic: async () => {
      throw new Error("DNS checks need a connected gateway; this is a demo.");
    },

    dnsBlockingCatalog: async (): Promise<DnsBlockingCatalog> => ({
      version: "2026-11-28",
      recommended_ids: ["hagezi-light"],
      lists: [
        {
          id: "hagezi-light",
          file: "light",
          title: "HaGeZi Light",
          description: "Lightweight blocking for ads, trackers and some unwanted domains.",
          category: "mixed" as const,
          category_label: "Ads, tracking and security (mixed)",
          recommended: true,
        },
        {
          id: "hagezi-nsfw",
          file: "nsfw",
          title: "Adult content",
          description: "Optional adult-domain blocking.",
          category: "adult" as const,
          category_label: "Adult content",
          recommended: false,
        },
        {
          id: "hagezi-gambling-mini",
          file: "gambling.mini",
          title: "Gambling",
          description: "Optional gambling-domain blocking.",
          category: "gambling" as const,
          category_label: "Gambling",
          recommended: false,
        },
      ].map((item) => ({
        ...item,
        homepage: "https://github.com/hagezi/dns-blocklists",
        license_url: "https://github.com/hagezi/dns-blocklists/blob/main/LICENSE",
        source: {
          id: item.id,
          url: `https://raw.githubusercontent.com/hagezi/dns-blocklists/main/adblock/${item.file}.txt`,
          format: "abp" as const,
          enabled: true,
          interval_secs: 86400,
          max_stale_secs: 259200,
          metadata: { title: item.title, publisher: "HaGeZi", license: "GPL-3.0" },
        },
      })),
    }),
    dnsManagement: async () => view(),
    dnsStatus: async () => status(),
    dnsManagementPatch: async (_household, body: DnsManagementPatchBody) => {
      const b = asRecord(body);
      const expected = b.expected_config_version;
      const operations = (Array.isArray(b.operations) ? b.operations : []) as DnsOperation[];
      if (typeof expected !== "number" || !Number.isInteger(expected) || expected < 0) {
        throw new ApiError("expected_config_version must be a non-negative integer", 400);
      }
      if (expected !== desired.config_version) {
        throw new ApiError(STALE_MESSAGE, 409);
      }
      // Id checks in order, like the server: unknown id 404, add_list of an existing id is a no-op
      // when the source is identical and 409 when it differs. Everything else is validated (400).
      const effective: DnsOperation[] = [];
      let working = desired.config;
      for (const op of operations) {
        if (op.op === "add_list") {
          const found = working.sources.find((s) => s.id === op.source.id);
          if (found) {
            if (canonicalSource(found) === canonicalSource(op.source)) continue;
            throw new ApiError(
              `list "${op.source.id}" already exists with a different source`,
              409,
            );
          }
        } else if (op.op === "set_list" || op.op === "remove_list") {
          if (!working.sources.some((s) => s.id === op.id)) {
            throw new ApiError(`list "${op.id}" not found`, 404);
          }
        }
        effective.push(op);
        working = applyDnsOperations(working, [op]).config;
      }
      if (effective.length === 0) return { changed: false, ...view() };
      const errors = validateDnsOperations(effective, desired.config, expected);
      if (errors.length > 0) {
        throw new ApiError(errors[0].message, 400, { error: errors[0].message, fields: errors });
      }
      const { config } = applyDnsOperations(desired.config, effective);
      const before = JSON.stringify(desired.config);
      if (JSON.stringify(config) === before) return { changed: false, ...view() };
      desired = {
        ...desired,
        config_version: desired.config_version + 1,
        body_sha256: fakeDigest(config),
        config,
        updated_at: new Date().toISOString(),
        updated_by: "demo-user-admin",
      };
      return { changed: true, ...view() };
    },
    dnsCacheClear: async (_household, expectedConfigVersion): Promise<DnsCacheClearResult> => {
      if (expectedConfigVersion !== desired.config_version) throw new ApiError(STALE_MESSAGE, 409);
      const nowMs = Date.now();
      if (clear && nowMs - clear.createdAtMs < CLEAR_COOLDOWN_SECS * 1000) {
        return {
          clear_seq: clear.seq,
          config_version: clear.configVersion,
          expires_at: new Date(clear.createdAtMs + CLEAR_TOKEN_SECS * 1000).toISOString(),
          created: false,
          cooldown_secs: CLEAR_COOLDOWN_SECS,
        };
      }
      clear = { seq: ++clearSeq, createdAtMs: nowMs, configVersion: desired.config_version };
      return {
        clear_seq: clear.seq,
        config_version: clear.configVersion,
        expires_at: new Date(nowMs + CLEAR_TOKEN_SECS * 1000).toISOString(),
        created: true,
        cooldown_secs: CLEAR_COOLDOWN_SECS,
      };
    },
    dnsListRefresh: async (_household, sourceId): Promise<DnsRefreshResult> => {
      const source = desired.config.sources.find((s) => s.id === sourceId);
      if (!source) throw new ApiError("list not found", 404);
      if (!source.enabled) throw new ApiError("list is disabled", 409);
      const existing = refreshes.get(sourceId);
      const nowMs = Date.now();
      if (existing && nowMs - existing.createdAtMs < REFRESH_COOLDOWN_SECS * 1000) {
        return {
          source_id: sourceId,
          refresh_seq: existing.seq,
          config_version: existing.configVersion,
          expires_at: existing.expiresAt,
          created: false,
          cooldown_secs: REFRESH_COOLDOWN_SECS,
        };
      }
      const entry = {
        seq: ++refreshSeq,
        createdAtMs: nowMs,
        configVersion: desired.config_version,
        expiresAt: ahead(10),
      };
      refreshes.set(sourceId, entry);
      return {
        source_id: sourceId,
        refresh_seq: entry.seq,
        config_version: entry.configVersion,
        expires_at: entry.expiresAt,
        created: true,
        cooldown_secs: REFRESH_COOLDOWN_SECS,
      };
    },
  };
}
