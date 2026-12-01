# Accepted DNS management UI contract

Accepted backend: `b41ceb3b` on `feat/network-hermes-continuation`.
Managed device SafeSearch passed independent review on source `86525383`:
32 server management tests, 73 worker/integration tests and strict clippy.
Managed global SafeSearch passed independent review on source `13c17587`: 30 server
tests, 63 library tests, 36 worker tests and strict vantyr-network-dns clippy.
The earlier integrated settings/cache-clear validation remains recorded below.
Combined validation: 28 server tests, 70 worker/listener/SafeSearch tests,
five converter tests, then strict vantyr-network-dns/network-runtime all-target clippy.
This accepts HTTP settings/cache-clear integration, not household deployment or
an already validated frontend. All paths below include the existing `/api` prefix.

| Method and route | Ordered DTO and source | Authorization | Result and conflict semantics |
|---|---|---|---|
| GET `/api/network/households/{hid}/dns/management` | `ManagementView`, `server/src/network/dns_management_dto.rs:563`: `desired` nullable, `delivery` array, `supported`. `DesiredView:541`: `config_version`, `body_sha256`, `config`, `created_at`, `updated_at`, `updated_by` nullable. | Session and explicit household `network_admin`. | Desire and delivery evidence only; saving does not prove worker application. No desired config is `desired:null`. |
| PATCH same route | `PatchBody:278`: `expected_config_version`, `operations`; `PatchOperation:287`. Runtime operations are `{op:"set_runtime_settings",runtime:RuntimeSettingsDto}` and `{op:"reset_runtime_settings"}`. | Same grant plus existing CSRF middleware. | `PatchResult:570` is flattened: `changed`, `desired`, `delivery`, `supported`. Expected version 0 creates; otherwise exact current version required. Stale 409: `expected_config_version is stale; reload the desired config`. Reload and preserve the draft for deliberate resubmission. Whole runtime reset restores defaults, clears managed SafeSearch and retains `runtime`. |
| POST `/api/network/households/{hid}/dns/cache/clear` | `CacheClearBody:588`: `expected_config_version`. `CacheClearResult:594`: `clear_seq`, `config_version`, `expires_at`, `created`, `cooldown_secs`. | Session, household `network_admin`, CSRF. | Same stale-CAS 409; 404 if no saved DNS config. Request queues a command; it does not prove a cache was cleared. Cooldown 60 seconds; token lifetime 600 seconds. Within cooldown returns the existing token with `created:false`, possibly targeting the previous config version. Respect returned version and expiry. |
| GET `/api/network/households/{hid}/dns/status` | `StatusView:682`: `desired_version` nullable, `gateways`. `GatewayStatusView:672`: `gateway_id`, nullable `delivered_version`, nullable `reported_version`, nullable `status`, nullable `cache_clear`. `CacheClearView:606`: `clear_seq`, `config_version`, `requested_at`, `expires_at`, nullable `delivered_at`, `attempted_at`, `acked_at`. | Session plus explicit household `network_admin` OR `network_events`. | Poll for the exact sequence and config version returned by POST. Requested, delivered, attempted and acknowledged are distinct timestamps. Null means no evidence of that step. Expiry without acknowledgement is not success. A new cycle replaces previous per-gateway delivery/ack state. |

All structs use the single current contract. Remove prior `schema_version`
metadata and use required `runtime`; do not keep a second DTO, dispatch path,
fallback reader or inferred conversion in the frontend. Existing list/catalog/
selected-service operations remain unchanged. Unknown fields are rejected.

`ManagementConfig:262` serialization order is `sources`, `catalog` nullable,
`selected_services`, `runtime` required. The server owns the digest and versions;
the UI need not reproduce canonical bytes or hashes.

`RuntimeSettingsDto:236` contains `cache`, `deny`, optional `safe_search`,
`device_safe_search`, then optional `block_page_html` last:

- `CacheSettingsDto:157`: `enabled` boolean (default true), `max_entries`
  integer (default 4096, range 0..65536 cached responses), then nullable
  `positive_min_ttl_secs`, `positive_max_ttl_secs`, `negative_min_ttl_secs`,
  `negative_max_ttl_secs`. Each non-null bound is 1..86400 seconds; minimum
  must not exceed maximum. Null means the resolver default. Disabled or zero
  entries disables caching; this is not a byte capacity or live entry count.
- `DenySettingsDto:191` is tagged by `mode`: `nxdomain` (default), `refused`,
  or `sinkhole` with nullable literal `ipv4`, nullable literal `ipv6`, and
  `ttl_secs` (default 60, range 1..86400). Sinkhole requires at least one
  correctly matched address family. Send the whole supported runtime object
  for replacement; this is not a patch of individual nested fields.

Managed SafeSearch uses the same PATCH route, grant, CSRF and CAS rules:

| Operation | Body | Effect |
|---|---|---|
| `set_safe_search` | `{op:"set_safe_search",safe_search:{enabled:true,google:true,bing:true,youtube:"strict"}}` | Replaces only the managed global SafeSearch policy; preserves cache, deny, sources, catalog and selected services. |
| `reset_safe_search` | `{op:"reset_safe_search"}` | Removes management of global SafeSearch; the worker restores its captured operator-local baseline. Preserves all other settings. |

`SafeSearchSettingsDto:224` requires `enabled`; `google` and `bing` default
false, and `youtube` defaults `off` with only `off`, `moderate`, `strict` accepted.
Unknown fields, provider addresses and provider domains are rejected. An omitted
`runtime.safe_search` means unmanaged and is omitted on serialization; existing
fixture bytes and digest remain unchanged. An explicit object with
`enabled:false` is a managed disabled policy, distinct from unmanaged.

Cache/deny edits using `set_runtime_settings` MUST carry saved global
`safe_search`, the saved `device_safe_search` map and `block_page_html` unchanged. Carry the saved
runtime object first and replace only cache/deny; avoid a separate carry list.
Omitting an optional field removes that management. Whole
`reset_runtime_settings` deliberately resets cache/deny AND removes global and
all device SafeSearch management and custom block-page HTML; workers restore
their captured SafeSearch baselines and the built-in page.
Its UI confirmation must say so. Use `reset_safe_search` for narrow
unmanagement, without inventing a default baseline in the browser.

Global SafeSearch is a default: each device's effective policy remains
authoritative. Narrow device management below replaces only that existing
device's SafeSearch policy, never its identity, source mapping or allow rules. `supported.safe_search` is true; `verified` remains false and
`worker_consumer` remains `opt_in`. Saving does not prove application. Upgrade
the worker before using these fields: strict older workers reject unknown fields,
and no fallback or automatic conversion is supplied. Local reload refreshes the
captured baseline; restart recovers it from the durable bundle.

The dedicated-operation E2E covers real worker pull/apply/report, UDP/TCP provider
answers, authoritative device override, no-op/audit/CAS/auth checks and durable
restart followed by narrow reset. Frontend implementation of this addition is
not yet accepted; the earlier HTTP evidence below predates these operations.

Managed per-device SafeSearch uses the same PATCH route, session/grant, CSRF
and exact CAS rules. It adds no device-creation or IP/person-mapping endpoint.

| Operation | Body | Effect |
|---|---|---|
| `set_device_safe_search` | `{op:"set_device_safe_search",device_id:"<UUID>",safe_search:{enabled:true,google:true,bing:false,youtube:"off"}}` | Replaces one existing device's whole provider policy; all other device entries, global SafeSearch and other config fields stay unchanged. |
| `reset_device_safe_search` | `{op:"reset_device_safe_search",device_id:"<UUID>"}` | Removes one managed entry; the worker restores its captured local override, or inheritance when that baseline was absent. |

`runtime.device_safe_search` is a UUID-keyed map using the same provider DTO.
An empty map is omitted on canonical serialization and means no managed device
entries. The cap is 256 entries, subject also to the existing 16 KiB config cap.
An explicit `{enabled:false}` entry is managed-off, distinct from removing it.
Old fixture bytes/digest remain unchanged when the map is absent/empty.

Inside the household-locked transaction, every key in the FINAL desired map
must name a real inventory device assigned in that household. This check covers
ALL patch paths, including whole-runtime replacement; failure returns 400 with
no version or audit change. Reset may remove a stale/deleted target because only
remaining keys are validated. Narrow global `reset_safe_search` leaves device
entries intact; whole runtime reset clears them all.

`supported.device_safe_search` is true only for the accepted server/worker
slice. Saving is desired state, not applied or verified state. Every receiving
worker requires ALL managed IDs in its own operator configuration: a missing
local target rejects its entire candidate and retains last-known-good with a
truthful apply error. No entries are silently skipped. There is no cross-worker
registry/reconciliation or guarantee every household gateway applied the map.
Do not infer an IP/person association from inventory or UUID equality.

The real server/worker E2E covers household target checks on whole-runtime and
narrow operations, no-op/audit/CAS/auth, real UDP/TCP answers, baseline capture,
durable restart/narrow reset and missing-local-target error/LKG preservation.
Frontend controls and browser behavior remain separate acceptance gates.

Managed block-page HTML uses the existing
`PATCH /api/network/households/{hid}/dns/management`, network-admin grant,
session/CSRF and exact `expected_config_version` CAS. The operations are
`{op:"set_block_page_html",html:"<h1>Access blocked</h1>"}` and
`{op:"reset_block_page_html"}`. Set canonicalizes incoming HTML with the shared
closed policy and stores/digests those canonical bytes; whole runtime replacement
uses the same write policy. Both raw and canonical snippets are capped at 4096
UTF-8 bytes within the total config cap. Scripts, attributes, CSS and resource
URLs are not supported. There are no variables or template IDs. Stored reads
and worker application require exact canonical bytes and never repair them.
Narrow reset clears only HTML and restores the built-in page; other settings
are preserved. No-op and stale CAS retain their existing semantics. Audit stores
operation names, not HTML content.

The optional operator-local page listener remains default off and independent
of deny settings. Saving content cannot enable or bind it. The backend E2E
proves real delivery and page GET, restart and reset, not browser interception.
A reachable sinkhole listener on port 80 can serve ordinary HTTP; HTTPS/HSTS
cannot display this page through DNS alone. No custom-page support flag or
verification claim is supplied. Frontend wiring is deferred.

JSON/semantic validation returns 400; request bodies over 32 KiB return 413.
Saved canonical config is limited to 16 KiB. Other 409s include conflicting
source IDs and exhausted counters: do not treat every 409 as stale CAS.
No typed machine-readable error discriminator is added by this slice.

The worker's same-version/different-digest fence is not an admin CAS error or
an interactive conversion API. Applied failures appear in gateway status;
never silently reset settings, retry a conversion, or label the gateway verified.
Existing installations use the explicit stopped-writer procedure in
`server/scripts/README.offline0085.md`, including evidence backup and bundle
conversion. Migration/checksum handling stays outside the browser UI.

The worker clears once per live sequence/version and retries an unacknowledged
report while its token is live. Failed application of a newer config does not
replay an old clear acknowledgement or block status reporting. Clearing does
not advance bundle generation; timestamps are preserved rather than refreshed
on restart. There is no returned entries-cleared count.

Exact rewrites, other per-device settings, upstream/listener/trust/path settings,
hosts files, bogus-address controls and other local runtime features have no
management fields in this contract. Rate-limit, retention, stale-serving and
verification flags remain false. These local capabilities must remain unavailable
in real UI controls until separately wired.
Real DNS events/statistics use their existing endpoints, not these flags.

Fixtures: `tests/network-contracts/dns-management/read.json` and `report.json`.
Real server/worker regressions: `server/src/network/dns_management_e2e_tests.rs`,
including full upgrade, settings/reset/clear flow and failed-apply/new-clear
regression. Frontend still requires typecheck/lint, source review and honest
real-HTTP validation; no frontend tests or browser runs are authorized here.

Frontend implementation through `dde41e93` on `feat/network-ui-hermes` is
source-reviewed within the DNS settings/cache-clear slice. Typecheck, lint and
format checks passed as reported by its owner; no real-server or browser pass
is claimed. The POST token drives polling even before gateway delivery exists;
expiry schedules a final status fetch, and one acknowledgement does not imply
that every gateway has cleared. Draft/editor state remounts on source/household
changes. Remaining limits: a page reload forgets the browser's pending token,
expiry uses the client clock, and live tokens poll every five seconds until
expiry. Existing per-gateway evidence remains authoritative after reload.

Real HTTP verification passed against backend `61d60cd3` using the exact
frontend endpoint/client/validator/form modules from `dde41e93`: 19 product
cases and two setup checks, all passing. A standalone loopback server and fresh
PostgreSQL ran genuine migrations, session login, CSRF and explicit household
grants. Covered default first save, four-field current config, non-default
cache/sinkhole update, reset, exact stale-CAS error, clear creation/cooldown/
stale version, truthful undelivery with a real gateway but no worker, events-only
read access, forbidden management/household/grant reads, missing session/CSRF,
unknown fields and the request-body cap. All disposable state was removed.
This used a Bun cookie-jar fetch shim and exact extracted TypeScript modules,
not a browser: CORS, browser cookie policy, rendering, timers and interactions
remain untested. Real worker apply/ack evidence is the separate backend E2E
scope above, not a claim from this no-worker HTTP diagnostic.

Frontend SafeSearch candidates `2d40f823` + `b4845052` + `37118686` are
source-reviewed: a global-default card uses only the narrow operations, and
cache/deny edits carry the live whole saved runtime before replacing their own
fields. That preserves global and device policies without an expanding carry
list. Whole reset explicitly names both global and device management. The latest
preservation candidate passed independent typecheck (including forced rebuild),
lint, formatting and 16 outside-repository module checks. Owner integration is
pending; no per-device control or new real-HTTP/browser acceptance is claimed.
