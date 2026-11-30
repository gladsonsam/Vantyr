# Proxy event ingestion and history

This contract stores bounded worker observations. It does not establish that
every device request used the proxy, that a reported person was independently
verified by the server, or that a response body completed. The standalone worker
uploader remains a separate integration. The app-owned Home runtime has a bounded
source implementation that sends stable capture IDs through this same service;
its full traffic-to-history gate is still pending. Accepting a batch alone is
not evidence of that connection.

## Routes and authorization

| Method | Path | Authority |
| --- | --- | --- |
| POST | `/worker/network/proxy/events` | Current proxy gateway Bearer credential with explicit `report_proxy_events` command |
| GET | `/api/network/households/{hid}/proxy/events` | Dashboard session and household `network_admin` or `network_events` grant |
| GET | `/api/network/households/{hid}/proxy/stats` | Same household read grant |

Worker ingestion is outside dashboard cookie/CSRF authentication. A cookie,
dashboard role, another gateway, another household, DNS-kind credential or
another command does not authorize it. Duplicate Authorization fields are
refused. Existing credentials gain no command implicitly. Reads require no
CSRF header; credential issuance remains a protected dashboard mutation.

The existing shared worker peer limiter remains unchanged: burst 20 and one
replenished request every five seconds. This is not five requests per second.
Capacity and control-plane fairness require separate real-server measurements.

## Worker request

The JSON body has a 64 KiB limit, rejects unknown fields, and contains 1–16
events. Its fields are `audience` (`vantyr-gateway-worker`), `command`
(`report_proxy_events`), `household_id`, `gateway_id`, `kind` (`proxy`),
`batch_id`, `worker_instance_id`, `dropped_events`, and `events`.

Each event contains:

| Field | Meaning |
| --- | --- |
| `event_id`, `observed_at`, `device_id` | Stable event UUID, UTC occurrence time and current household device association |
| `reported_person_id`, `identity_assurance`, `context_id` | Optional reported person and worker-local correlation; assurance is `worker_device` or `worker_session` |
| `visibility` | `plain_http`, `inspected_https`, or `connect`, consistent with origin scheme |
| `method`, `origin`, `path` | Supported HTTP method, scheme/host/port origin and encoded path only |
| `allowed`, `reason_code` | Worker policy decision and supported fixed decision identifier |
| `response_status` | Optional response-head status, 100–599; not body completion |
| `policy_revision` | Reported nonnegative bounded revision |
| `filter_source` | Optional selected-list identifier, kind and revision; list provenance is separate from page categorization |

Connection-only observations use method `CONNECT`, an explicit-port
`connect://host:port` origin and an empty path. They can match a domain alert,
but cannot establish a page URL or satisfy a path rule. A parent-authorized
Home device may report while its device capability is current, before the
parent assigns it to a person. Existing assigned-device reporting remains
supported. Neither association establishes who was using the device.

`worker_device` requires absent person/context; `worker_session` requires both.
The person must belong to the household, but this does not validate a session
or prove a human actor. A context UUID is never dereferenced as a server session
or enrollment reference. Instance UUIDs are also worker assertions. A decision
code describing a worker's verified-person rule does not upgrade this provenance.

CONNECT/opaque-tunnel events cannot invent a visited `/` page. Origins exclude
userinfo, queries, fragments and non-root paths. Paths exclude queries,
fragments, controls, ambiguous escapes and obvious credential-marker segments;
they are at most 2,048 bytes. Conservative screening can reject legal paths and
cannot prove that every application-specific path is secret-free. No bodies,
headers, credentials or query tokens are accepted. Observations are at most
30 days old and at most 60 seconds in the future. IDs must be non-nil; counters
and revision must fit signed 64-bit storage.

Success returns `ok`, household/gateway/batch IDs, `event_count`, `inserted`,
`duplicates`, `replayed`, `worker_instance_id`, `reported_dropped_events`,
`history_complete: false`, `identity_provenance:
worker_reported_not_server_verified`, `worker_instance_assurance:
worker_reported` and `dedupe_scope: retained_receipts_and_event_ids`.
An exact batch replay inserts zero and counts its events as duplicates.

Batch and event conflicts return 409 while their metadata remains retained.
Event hashing covers the accepted raw typed DTO before origin normalization,
and binds the reported instance. Thus explicit default-port changes cannot
silently reuse an event ID. This is bounded dedupe, not permanent tombstones:
age/count eviction eventually forgets IDs. Batch JSON transport whitespace is
not part of typed-payload identity.

## Reads and retention

History query fields are `device_id`, `person_id`, `from`, `to`, `limit` and
`cursor`. Stats accepts the same filters except `limit`/`cursor`. Unknown keys
are rejected. Times are RFC3339, ordered, within 30 days, and cannot end in the
future. Omit `to` for the server's current instant. `limit` is 1–200 (default
50); the positive cursor is an immutable row ID, always scoped again by the
household and filters. Foreign or unknown device/person filters return no rows
without disclosing current inventory membership.

History returns `events`, `next_cursor`, `retention_secs`,
`retained_event_cap: 5000`, `history_complete: false` and the explicit identity
provenance above. Each row has `id`, `gateway_id`, `worker_instance_id`,
`received_at` and its `event` object. Stats returns `counts` containing
`observed_requests`, `allowed`, `denied`, `plain_http`, `inspected_https` and
nullable `last_seen`, plus retention/completeness/provenance. Counts describe
retained observations, not total device browsing.

The latest saved household policy's `event_retention_secs` controls maximum
retention, bounded by the shared 30-day cap; without a policy, the default is
seven days. A later increase never extends an existing row's expiry. Reads and
writes enforce expiry and caps under the household lock; the production idle
sweep deletes at most 5,000 expired events and 1,000 receipts per tick. Each
household retains at most 5,000 events and 1,000 receipts. Device/person/gateway
UUID assertions have no mutable identity joins or deletion cascades that could
rewrite historical attribution. Household deletion removes its own history.

Errors include 400 for malformed/bounded input (including more than 16 events),
401 for invalid worker scope, 403 for missing dashboard grant or CSRF on
protected mutations, 409 for retained-ID payload conflicts, 413 for body size,
and 429 for the existing peer limiter. Queries do not accept worker Bearer
credentials as dashboard sessions.

## Evidence and boundaries

Authorized validation passed 13 pure DTO/service tests, seven PostgreSQL/HTTP
tests, and the one corrected affected PostgreSQL/HTTP test in separate gates.
This was not a single green 21-test invocation. The gates cover scope/CSRF,
privacy/bounds, raw-payload conflict handling, cursor/filter behavior, retained
identity after deletion, restart history, policy retention/resource caps and
cross-gateway receipt collisions. Two runner cleanup checks initially reported
uncertainty; later exact-container absence checks independently confirmed
removal and separate confirmations preserve the original reports.

All-target server compilation and strict lint passed on this candidate.
Root integrated the reviewed slice as `1baf5af2` (source `6204bc86`). Combined
server/DNS all-target strict lint passed on the assembled source. These read
APIs are accepted for frontend wiring; the actual uploader remains required.
The tests use disposable PostgreSQL 16 and real HTTP; they do not establish
live controller configuration, OS trust enrollment, actual worker upload,
complete visibility, or production throughput.
