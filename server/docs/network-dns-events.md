# Durable DNS events and statistics (server foundation)

Status: **server foundation and production worker integration independently reviewed; parent cancellation-accounting fix verified.** Migrations `0081` and `0084` are additive; migrations `0073`–`0080` and their checksums are untouched. This slice stores worker-reported DNS observations and serves bounded query-log/stats reads. It does **not** configure a worker, publish policy, change management revisions, claim enforcement, or verify coverage. The worker integration is in `vantyr-network-dns`; no proxy, runtime, filter, frontend, lab or host-network changes are implied.

## Routes and grants

| Route | Method | Grant / credential | Body cap |
| --- | --- | --- | --- |
| `/worker/network/dns/events` | POST | Bearer command `report_dns_events`, kind `dns` | 256 KiB |
| `/api/network/households/{hid}/dns/events` | GET | `network_admin` **or** `network_events` | — |
| `/api/network/households/{hid}/dns/stats` | GET | `network_admin` **or** `network_events` | — |

The worker route is top-level and cookie-free; it shares the existing peer-IP governor (burst 20, one token per 5 s) with the other worker routes. The read routes live under `/api`, inherit OIDC session cookie + CSRF; a Bearer alone gets 401 on them and a cookie alone gets 401 on the worker route. Platform roles never imply network access; a grant on another household returns 403. `network_enroll` alone never reads events.

`report_dns_events` is a **new explicit opt-in command**. `normalize_commands(None)` still returns heartbeat-only, migration `0081` replaces the command CHECK with no row UPDATE, and issuance/rotation reject unknown commands with a 400 naming the full allowlist. Existing heartbeat, `read_policy`, `read_dns_management` and `report_dns_status` credentials gain nothing. Authorization rechecks audience, command, household, gateway, kind, expiry, revocation, gateway-enabled and constant-time secret proof from the locked credential row (`authorize_worker_on_conn`).

## Attribution rules (non-negotiable)

1. A record is a **worker observation of a DNS query on a device/network path**, never a verified person action. There is no `person_id` and no `verified`/`enforced` field in the request or response. The read row always emits `person_label: null` and `evidence: "network_observation"` (weak evidence, never a verified session).
2. `device_id` is optional. When present it is accepted only if a `network_assignments` row exists for `(device_id, household_id)`; it identifies a device, not the human using it. Null/unknown stays unknown. `device_label` is a plain inventory join label, not an identity claim. When it is null, reads add `address_device_id` and `address_device_label`: the household device that the router or its own agent currently shows at `client_addr`, for lookups made since it has held that address without a gap. An address claimed by more than one device resolves to null. The `device_id` filter and `top_devices` use the same match. It is never stored, never names a person and never feeds policy.
3. `observed_at` is worker-reported and bounded to `[now − 30 d, now + 60 s]`. The server records `received_at` separately. Neither is freshened on reads.
4. `name`/`domain` is a DNS query name only: validated domain shape, no URL, path, query string, fragment, userinfo, control characters or secret markers. `filter_source_id` is an opaque operator id, never a URL. `reason_code`, `applied_rule`, `upstream`, `filter_source_kind` and `correlation_id` are bounded, sanitized tokens. No body, header, credential, raw ETag or page content is stored. A database CHECK mirrors the free-text guard.
5. Counts reflect **actual received, deduplicated observations** inside the requested window only. `(household_id, event_id)` is unique, so replays cannot double-count. Statistics do not imply enforcement, canary success or coverage of off-path/DoH/QUIC traffic.
6. Supported source is **only `dns`**. `proxy` and `agent` ingestion is not implemented; reads report `sources: ["dns"]` and `unsupported_sources: ["proxy","agent"]`. A `source` filter other than `dns` is a 400, not a silent empty result. No inspection counts are invented. Grouping by host is not provided (`by_host` is deliberately absent); the domain grouping is query-name based.

## Worker batch shape (`deny_unknown_fields`)

```
EventBatchBody {
  audience: "vantyr-gateway-worker", command: "report_dns_events",
  household_id: Uuid, gateway_id: Uuid, kind: "dns",
  batch_id: Uuid,
  events: [ DnsEvent { ... } ]   // 1..=256
}
DnsEvent {
  event_id: Uuid, observed_at: RFC3339,
  device_id?: Uuid,
  name: domain (<=253, normalised lower-case, root dot stripped),
  query_type: A|AAAA|CNAME|SOA|TXT|MX|SRV|NS|PTR|CAA|SVCB|HTTPS|DNAME|DS|DNSKEY|ANY,
  protocol: udp|tcp|dot|doh|doq|dnscrypt|h3|unknown,
  allow: bool, reason_code: <=64, policy_revision?: 0..=i64::MAX,
  applied_rule?: <=200, upstream?: <=64,
  cache_state: hit|miss|stale|bypass,
  flags?: { rd?, cd?, ra?, ad? },
  filter_blocked?: bool, filter_source_id?: <=64,
  filter_source_kind?: list|service, denied_alias_target?: domain,
  correlation_id?: <=64
}
```

Validation happens before any database work: unknown fields, empty/oversized batches, duplicate `event_id` within a batch, bad domains/enums/timestamps, out-of-window times, unscoped `device_id`, wrong audience/command/kind and unauthorised credentials are refused (400/401) without writes.

**Dedup and replay.** A batch receipt is keyed `(household_id, gateway_id, batch_id)` and stores only a SHA-256 of the canonical accepted bytes plus counts. An exact replay returns the original outcome with `replayed: true` and inserts nothing new; the same `batch_id` with different bytes is a 409. Overlapping `event_id`s in a later batch are skipped (`duplicates`). Ingest runs under the `household → gateway → credential` lock; concurrent batches cannot exceed the hard caps.

## Read contracts

`GET .../dns/events` query parameters (strict, unknown fields → 400): `domain` (substring, escaped) or its alias `q`, `device_id`, `reason` (exact), `allow=true|false` or `decision=allow|deny`, `source=dns`, `from`/`to` RFC3339 inclusive (`from <= to`, bounded to 30 d age and 60 s future skew, default last 24 h), `limit` 1..=200 (default 50), `offset` 0..=100000, and `cursor` (opaque base64url keyset; mutually exclusive with `offset`).

Response fields include the frontend integration shape: `event_id`, `time`/`observed_at`, `received_at`, `source`, `device_id`, `device_label`, always-null `person_label`, `evidence`, `domain`, `effect` (`allow`/`deny`), `allow`, `reason`/`reason_code`, `policy_revision`, `correlation_id`, protocol/query/cache/upstream/rule/filter metadata and flags. Envelope: `total`, `has_more`, `next` (cursor or offset string), `next_offset`, `next_cursor`, `pagination_limited`, `truncated`, `from`/`to`, `observed_only: true`, `sources`, `unsupported_sources`, and `retention { keep_days, oldest_stored, stored_count, cap_count }`. `total` and page come from one `REPEATABLE READ` snapshot with identical predicates. `truncated` is true when the page hit the offset cap or the household count cap may have evicted earlier matches.

`GET .../dns/stats` query parameters: `window` in `1h`, `24h` (default), `7d`, `30d`; optional `device_id` (must be assigned in this household). The response exposes requested `window_start`/`window_end`, `actual_window_start`/`actual_window_end` (retained observation timestamp bounds; empty data falls back to requested bounds, not proof of coverage), `retention_days`, `oldest_stored`, `newest_stored`, `stored_count`, `cap_count`, and `shortened`. `shortened` is true when the household's log starts inside the requested window, also for a single device; `actual_window_start` is then where the log starts. It does not prove that eviction occurred, distinguish its cause, or establish continuous coverage; `last_ingest_at` tells whether reports still arrive. All figures (`total_queries`, `allowed`, `blocked`, `time_series` with `count` and `blocked` per bucket, `top_domains`, `top_blocked`, `top_devices`, `unknown_device_queries`) come from received, deduplicated rows in the same window and snapshot; empty time buckets are real zeros. Top lists are capped at 20 with explicit truncated flags. `time_series` includes the requested upper boundary in its final bucket and sums to `total_queries`. `sources`/`unsupported_sources` and `observed_only: true` make the scope explicit.

## Retention

`dns_events_retention.rs` clamps environment overrides (`VANTYR_DNS_EVENT_DAYS`, `VANTYR_DNS_EVENT_MAX`, `VANTYR_DNS_EVENT_BATCH_MAX`) to hard caps (30 days, 2,000,000 events and 10,000 receipts per household; defaults 7 days, 1,000,000 and 1,000). A busy home makes about 500,000 lookups a day. There is no unbounded archive and no synthetic count.

- **Age:** every ingest deletes up to 2,000 expired rows through the time index. Reads hide rows past the limit before they are deleted.
- **Count:** checked after an ingest commits, at most every five minutes per household, so a home can briefly hold a little more than its limit.
- **Idle households:** `prune_dns_events` applies both limits in the startup and periodic retention task.
- **A lower limit in the privacy settings** deletes at once. Alert history is shortened with the setting; lookups are deleted in transactions of 2,000 rows so ingest is not held up, and a large job finishes after the response.

A million rows take about 225 MB of table and 235 MB of indexes. `stored_count` is exact up to 50,000 rows and may be a minute old above that.

Batch receipts only cover a retried batch (the worker retries once, within minutes), so 1,000 is enough. Each event also leaves a replay guard in `network_alert_admissions` for 24 hours, pruned together with the count check. A lookup that arrives later than that is stored but raises no alert.

## Verification

`SQLX_OFFLINE=true DATABASE_URL=<throwaway PG> cargo test -p vantyr-server --locked --offline dns_events`: 10 passed / 0 failed against fresh migrated databases and real HTTP: credential/cookie/CSRF/grant/tenant separation, invalid batches with no writes, replay/dedup/concurrent batches, filters/pagination/cursor, stats windows/counts/series/top lists/shortening honesty, and age+count retention through the production helper. `cargo fmt --all --check` and strict scoped clippy (`-D warnings`) are clean. All new SQL uses the runtime `sqlx` API, so `server/.sqlx` is unchanged. No dependency or manifest change.

## Gaps (explicit)

- The `vantyr-network-dns` worker now has an opt-in producer for this route and a real server↔worker E2E test; see `crates/network-dns/docs/network-dns-event-reporting.md` and `server/src/network/dns_events_worker_e2e_tests.rs`. CLI wiring is `--dns-events <FILE>` (default off), and migration `0084` adds the explicit `cache_state: "unknown"` value. The worker never fabricates a hit/miss or upstream identity.
- No proxy or agent observation ingestion, no inspected/traffic-count synthesis, no `by_host` grouping, no verified-person attribution, no canary/coverage signal, no policy management/history change and no UI work.
- Read/ingest semantics are DNS-observation-only; the 30-day maximum age is a storage bound, not a coverage promise.

Independent server-foundation review confirmed 10 focused tests and 117 network tests, formatting, strict clippy and SQLx preparation checks. Parent follow-up rejects root-dot-only names before database writes and preserves PostgreSQL microseconds in bounded opaque cursors. The opt-in worker emits batches through its real reporting loop.

Parent validation after the cancellation fix: nine event unit tests (including multi-batch cancellation for HTTP and transport retry), the real-binary event process test, and strict scoped clippy for DNS/server all pass. Cancellation restores all pending batches in FIFO order; oversized responses are terminal. Rust validation is serialized with the shared flock.
