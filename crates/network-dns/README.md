# vantyr-network-dns (`vantyr-dns`)

A policy-connected filtering resolver built on the pinned Hickory 0.26.4 wire
machinery. There is no hand-written DNS parser. By default the worker is fully
in-memory; durable state is **opt-in**.

## Modes

| Mode | Flags | Behaviour |
|---|---|---|
| In-memory (default) | `--config <FILE>` | Validate, bind one high loopback UDP+TCP port, serve. Restart reads the config again. No files are written. |
| Durable | `--config <FILE> --state <FILE> --worker <ID>` | On first run only, bootstrap from the config into one atomic state file. On restart the file is authoritative and the config is used only to confirm the household identity and for explicit reloads. |
| Durable restart | `--state <FILE> --worker <ID> [--config <FILE>]` | Load the bundle and serve. A missing config file is fine while a state file exists. |

`--check-config <FILE>` validates without binding. On Unix,
`--state-status --state <FILE> --worker <ID>` prints local bundle metadata
(schema, household, worker, revision, published/saved times) and never binds.

## The one durable bundle

The state file holds exactly one JSON document: a `TypedSnapshot<Bundle>` with
`schema`, immutable `household_id` and `worker_id`, a monotonic `highwater`,
`saved_at`, and a `Bundle`. The bundle contains the complete DNS `Config`
(bind, upstreams, local zones, deny mode, profiles, devices) and the `Policy`
derived from it, including the **original** `policy.published_at`.

There is no second policy file and no independent config file that could
disagree with it. An optional top-level `policy_published_at` in the config
sets the publication time at bootstrap or reload; when omitted, the caller's
clock (`Utc::now()` in the CLI) is used and the value is persisted. A restart
never refreshes it, so an aged policy keeps failing closed for new allows.

File rules, unchanged from the shared runtime: mode `0600`, `O_NOFOLLOW` on
Unix, same-directory temp file, full write and sync, atomic rename, trusted
parent directory, single process. Durability is for a **process restart**;
the parent-directory sync after the rename is best effort and power-loss
survival is not claimed. The file is local durability only — not controller
authentication or proof of a canary.

## Reload

`DnsServer::reload(candidate_bytes, now)` and Unix `SIGHUP` (which re-reads
`--config`, bounded to 64 KiB) both take the same path:

1. Parse and fully validate the candidate config.
2. Reject a changed bind address/port/loopback opt-in (**restart required**),
   a different household, or a revision that is not strictly greater than the
   applied high-water mark.
3. Build the complete catalog, policy and denial mode **off the request path**.
4. Persist the bundle first; a failed write leaves disk and runtime untouched.
5. Swap one `Arc<RuntimeSnapshot>` under a brief `RwLock`. Queries clone that
   `Arc` before any I/O, so policy, config, catalog (including CNAME checks)
   and denial mode always come from the same version, and no lock is held
   across an `.await` or an upstream lookup.

Any validation, build or persistence failure leaves the old version serving.
Rollback is a new, higher revision carrying earlier content; a lower or equal
revision is rejected. Startup with a malformed, foreign, wrong-worker or
otherwise corrupt state file fails closed **before a listener is bound** — it
never silently falls back to the config or invents a fresh policy.

## Controller policy pull (opt-in, read-only)

An **explicit** `--controller <FILE>` turns on one HTTPS policy read from the
operator-configured controller origin. Enrollment alone never configures a
worker. The pull is `POST /worker/network/policy/read` with a JSON body
`{"audience":"vantyr-gateway-worker","command":"read_policy","household_id":…,
"gateway_id":…,"kind":"dns"}` and a scoped `Authorization: Bearer <id>.<secret>`
header. The source is the accepted server DTO in
`server/src/network/policy_dto.rs` (`PolicyReadResponse`), reused as a typed
struct here — there is no second policy model.

- `--config <FILE> --state <FILE> --worker <ID> --controller <FILE>` performs
  one pull at startup, then serves. Add `--poll` for a bounded polling loop.
  `--controller` requires durable mode **and** `--config` (the local config
  supplies bind, upstreams, local zones, deny mode and the source-IP device
  map). `--poll` requires `--controller`. No flag accepts a raw secret.
- The options file and credential file must be owner-private (Unix mode 0600;
  no group/other bits). The credential file holds one line,
  `Bearer <uuid>.<43-char secret>`. Secrets live in `secrecy::SecretString`,
  are never `Debug`/`Display`-printable, and never appear in errors or logs.
- Options file (all seconds/bounds optional; defaults shown):

  ```json
  {
    "controller_origin": "https://127.0.0.1:8443",
    "ca_pem_path": "/etc/vantyr/controller-ca.pem",
    "credential_file": "/etc/vantyr/dns-read.credential",
    "household_id": "11111111-2222-3333-4444-555555555555",
    "gateway_id": "22222222-3333-4444-5555-666666666666",
    "poll_interval_secs": 60,
    "backoff_secs": 5,
    "max_backoff_secs": 300,
    "request_timeout_secs": 10,
    "max_response_bytes": 262144
  }
  ```

- `controller_origin` must be `https` with no path/userinfo/query/fragment.
  An explicit `ca_pem_path` adds a local CA to the trust store; chain and
  hostname verification stay on, redirects are disabled so the bearer cannot
  be replayed to another origin. Plain HTTP is never accepted by the binary.
  Intervals, timeout and response size are bounded; one pull is in flight at a
  time, failures back off exponentially, and `Ctrl-C`/SIGINT cancels and joins
  the poll task before shutdown.
- `library::sync_once(server, client, now)` is the library entry point; there
  is no caller-supplied config basis. It verifies schema, gateway, household,
  outer/inner revision, original publication time and the SHA-256 digest of
  canonical serde policy bytes **before** compiling or writing anything. That
  digest is content integrity, not a signature; authentication is TLS plus the
  scoped bearer. 401/403 (expiry, revocation, missing scope) and 404 are
  decided by the controller.
- Every update (local `reload`/SIGHUP and controller pull) takes one
  updates-only mutex and compiles from the **current** active snapshot. Queries
  only clone an `Arc` from the snapshot lock and never take the update mutex,
  so no lock is held across DNS or network I/O. A local reload that happened
  first is therefore the controller compile basis; a controller pull that
  happened first raises the high-water mark so a stale local reload cannot
  overwrite it. Neither path can restore startup zones, source-IP devices,
  deny mode, upstreams or profiles over a newer local mutation.
- The core `Policy` is compiled into the same durable bundle: baseline,
  exact/suffix/`any` matchers, rule ids, reasons, schedules, timezone,
  staleness and event retention are preserved **exactly** (`config.policy_at`
  must reproduce the whole policy), while transport, local zones, upstreams,
  deny mode and weak-IP device maps come from the local config. Person rules,
  exceptions, category rules, a non-deny default, or a profile referenced by
  a device but absent from the controller candidate are `Unsupported` — the
  old bundle keeps serving. Same revision + same whole policy is an idempotent
  no-op (no save-time or policy-age reset); same revision + different content
  is rejected; a newer policy goes through the same persist-then-swap path as
  SIGHUP with a monotonic high-water mark.
- Capability results are only `Unsupported`, `Unchanged` and `AppliedLocally`.
  `available()` means the local pull path works. There is **no** controller
  acknowledgement, applied receipt, canary or verified/enforced claim.

## Local list and selected-service filtering

An optional top-level `filter` object adds bounded **settings** to the 64 KiB
config; the validated list **bytes** never live in that config:

```json
"filter": {
  "sources": [
    { "id": "hosts-local", "format": "hosts", "path": "/etc/vantyr/hosts.txt" },
    { "id": "ads-local", "format": "abp", "path": "/etc/vantyr/ads.txt",
      "source_url": "operator attribution (metadata only, never fetched)" }
  ],
  "catalog": { "version": "v1", "services": [
    { "id": "video", "label": "Video", "version": "1", "evidence": "operator selection",
      "domains": [{"type":"exact","value":"video.example"},
                  {"type":"suffix","value":"social.example"}] }
  ]},
  "selected_services": ["video"]
}
```

- `hosts` sources use Hickory's maintained blocklist parser (bare domains,
  address prefixes, leading wildcards, IDNA canonicalisation); `abp` sources
  use the maintained adblock engine for `||host^`, `@@||host^`, `$important`.
  Regex, paths, cosmetic rules and context modifiers are rejected with
  diagnostics. A future subscription layer can hand validated bytes to the
  same compiler; this worker never fetches a URL.
- Only `enabled: true` sources are read. Setting `enabled: false` or removing a
  source removes its rules on the next reload; only service ids listed in
  `selected_services` can block. The catalog is operator-supplied domain sets,
  not an exhaustive feed or an app-identity claim.
- Bootstrap/reload reads each configured source as a bounded, regular,
  non-symlink file **before** binding or publishing, then compiles the
  immutable `FilterSnapshot` and persists its bytes plus derivation metadata
  (per-list SHA-256, accepted/rejected counts, selected services, totals) in
  the **one** bundle. Source paths are never re-read: an abrupt restart after
  a source file changed or vanished still serves the filter that was actually
  applied, with the original policy age.
- The one bundle store is explicitly raised to a 48 MiB serialization ceiling
  so the accepted 32 MiB raw aggregate fits after base64 + JSON overhead. The
  runtime default remains 1 MiB for every other store and all prior payloads;
  old bundles without `filter` stay valid.
- Household policy is authoritative. A query is checked against lists only
  after policy allowed it, so an `@@` `AllowException` is *list-layer only* and
  can never override a baseline, stale/core or household deny. Blocks apply to
  the initial question and to supported CNAME/differing-owner A/AAAA alias
  targets. Question filtering covers A/AAAA/CNAME/TXT/ANY so synthesized TXT
  and ANY rewrite answers cannot bypass hosts, ABP or selected-service blocks.
- Observations carry source id, list/service kind and an upstream rule only
  when the backend exposes one. Hickory lookups expose no matched entry, so no
  per-line hosts evidence is fabricated. `source_url` is attribution metadata
  and never appears in per-query observations or URL history.
- `DnsServer::apply_filter_material(revision, material, now)` is the small
  typed seam for a future fetch layer: validated material goes through the
  same compile -> persist -> publish path with no second filter store and no
  swallowed errors. Controller pulls preserve the current settings and
  material under the updates mutex, so a local filter change cannot be
  reverted to the startup filter by a later pull.

## Verified encrypted upstreams (DoT / DoH / DoQ)

A small `encrypted_upstreams` config array sits beside the existing literal
UDP/TCP `upstreams`. Each entry declares `scheme` (`dot`, `doh` or `doq`), an
IP-literal `bootstrap`, optional `port` (default 853 for DoT/DoQ, 443 for DoH),
the certificate `server_name`, an optional bounded `ca_pem`, and for DoH an
explicit `path`. DoQ has no path: the maintained Hickory QUIC client selects the
single `doq` ALPN from the shared rustls config and negotiates TLS 1.3 through
the library, with no early data and no custom verifier. Mixing plaintext and
encrypted upstreams is rejected; an encrypted root or route primary never adds
a plaintext or system resolver, never uses opportunistic encryption, and never
has a fallback (see "Explicit fallback" below).
The bootstrap is a literal address so the verification hostname is never
resolved a second time; for DoT the name is used for verification (SNI is
disabled upstream), for DoH it is also the TLS SNI with HTTP/2 ALPN, and for DoQ
it is the rustls certificate verification identity.

Trust is WebPKI roots plus the operator's explicit CA material, verified by
maintained rustls/Hickory code. All configured `ca_pem` values are pooled across
all encrypted upstreams; a CA added on one entry is trusted for every entry's
verification hostname. This is shared operator trust, not per-endpoint CA
isolation. No certificate-verification bypass or
plain/system fallback flag exists. All upstreams share one 8-entry cap; invalid
URLs, hostnames, zero ports, self-loops (including mapped IPs), malformed CA
material and oversized values are rejected before any listener binds. The
settings live in the one durable bundle, are preserved by controller pulls and
local reloads, and are recompiled unchanged after restart. H3 and DNSCrypt
**upstreams** are not part of this slice.

## Per-suffix upstream routes

`upstream_routes` is an optional, empty-by-default array of
`{ "suffix": "...", "target": { ... } }`. It is omitted from serialised bytes
when empty, so a bundle written before routes existed still round-trips
unchanged. The suffix is a non-root, wildcard-free fully qualified name;
duplicates are folded to lower case, and a route at or below an authoritative
`local_zones` origin is rejected so no name in that zone can egress. An
ancestor of a local zone is accepted because the maintained `Catalog` still
selects the more-specific local handler.

Each `target` is a closed tagged group: `{"mode":"default"}` is the **explicit**
return-to-root marker (and requires a configured root pool),
`{"mode":"plain","upstreams":[...]}` uses literal `IP:port` servers, and
`{"mode":"encrypted","upstreams":[...]}` uses the same verified DoT/DoH/DoQ
specs as the root pool. A group cannot mix plaintext with encrypted upstreams;
an encrypted group may contain DoT, DoH and DoQ. A route's explicit group is never
added to the root pool, so a private resolver cannot receive ordinary default
traffic. There is no route id, ordinal or registry: `Catalog::find` does the
one maintained longest-label-suffix selection. Unmatched names fall through to
the single root handler; a DNS error never falls back to another group. Only
the explicit fallback described below is consulted, and only on a typed
unreachable error from a plaintext primary.

All forwarders share one configured `cache.max_entries` response-count budget:
it is partitioned once across the root group and the explicit groups in
canonical suffix order, and `Default` aliases add no capacity of their own.
The configured capacities sum to `max_entries`; the maintained Hickory cache
still evicts eventually, so this is not an instantaneous hard bound. One
`CacheControl` handle clears every registered resolver. SafeSearch canonical
targets are followed through the selected `ZoneHandler::lookup`, so the same
route (or a local authoritative zone, with no network) is honoured for target
glue as for any other forward query.

## Explicit fallback (plaintext primary only)

UP-04 adds one optional, operator-declared fallback group. Root uses
`upstream_fallback`; a route uses a `fallback` key beside its `suffix` and
`target`. Both are the same closed `RouteTarget` shape used for primaries, are
absent from older bundles and are omitted again when unset. A fallback may be
plain or a verified encrypted upgrade, but it is never `{"mode":"default"}`
(that would be an implicit root reuse), and a route whose primary is
`default` or encrypted cannot declare one. An encrypted root primary likewise
cannot declare a root fallback: the maintained resolver pool can return one
aggregate `Timeout` after several peers, so the final `NetError` cannot prove
that an earlier peer did not answer or that a TLS failure was the cause. An
encrypted primary plus fallback is rejected by config validation rather than
risking an authentication downgrade.

One thin `ZoneHandler` wrapper calls the selected primary handler and, only on
an elapsed primary-stage budget, a returned `NetError::Timeout`, or an `Io` kind of
`ConnectionRefused`, `NetworkUnreachable`, `HostUnreachable`, `TimedOut` or
`NotConnected`, calls the explicit fallback handler sequentially. There is no
error-string parsing and no broad transport classifier: `NoConnections`,
`ConnectionClosed`, `Busy`, integrity errors, unknown variants, and returned
NXDOMAIN/NODATA/REFUSED/SERVFAIL are terminal. TLS/name/CA validation failures
are terminal too. Both attempts share one fixed ceiling derived from the two
existing 2s resolver budgets (4s overall); per-resolver concurrency options are
unchanged, and no new timeout, health, queue or metrics knob is added. Because
a pool reports an aggregate timeout, this decision does not claim visibility of
every earlier peer response.

Configured fallback replaces the primary's internal retry: each of its two
sequential pools gets one 2-second attempt under the shared 4-second ceiling.
Each whole lookup, including CNAME-following work, is capped at its half of
the deadline so the secondary always retains its own stage budget. Without a
configured fallback, the existing resolver retry setting is unchanged.

The wrapper is the ONE handler registered at that suffix, so `Catalog::find`
keeps one handler per name and SafeSearch target glue follows the same selected
handler and fallback as an ordinary query. Every actual primary and fallback
resolver is counted in the same single `cache.max_entries` partition and
registered once in the one `CacheControl`; a `Default` alias shares the whole
root handler and consumes no extra slot. Fallback upstreams go through the same
configured and actual-bound self-loop checks as primaries, including reload's
check against every live listener address. This bounded plaintext-primary slice
passed the focused real-socket tests, strict DNS/server lint and independent
source review. Encrypted-primary fallback, HTTP configuration and health modes
remain outside its acceptance.

## Explicit DNS-over-QUIC server listener

This operator listener and its explicit shutdown-release gate passed independent
review: ten DoQ tests, 26 related listener/upstream tests and strict all-target
clippy. The gate resolves the asynchronous UDP-port release found in the first
candidate. Same-process restart must use `stop_and_wait(timeout)` and handle its
error; ordinary `stop`/`stop_shared` only join tasks. Household deployment is
not validated by these tests.

A top-level `doq_listener` is an optional, default-off server listener on its
own UDP port:

```json
"doq_listener": {
  "enabled": true,
  "bind": { "address": "127.0.0.1", "port": 15354 },
  "cert_path": "/etc/vantyr/doq-server.pem",
  "key_path": "/etc/vantyr/doq-server.key"
}
```

It is inert unless `enabled` is true and both bounded paths are supplied. The
bind is UDP (a separate port from the plaintext, DoT and DoH listeners); public
addresses, unspecified addresses, privileged ports and self-loops are rejected,
and the OS-assigned address is checked against the other listeners after bind.
Certificate/key custody, validity and key matching use the same protected,
no-follow, descriptor-based preparation as DoT/DoH: material for the **actually
selected** config is prepared once, before any durable write or bind, and is
never re-read while serving. A change to any field of the block (including
enable/disable or a path) is a transport change and is rejected by reload.

DoQ runs on the very same `FilteringHandler` and immutable snapshot as the
plaintext, DoT and DoH sockets. Household policy, deny mode, local zones,
rewrites, CIDR/device selection, SafeSearch and applied management settings are
therefore identical on every transport. The client source is the accepted QUIC
connection address; no person, session or privilege is derived from it, and
forwarding metadata is never consulted. Event protocol reporting stays honest:
an encrypted-quic decision is labelled `unknown` rather than being given a new
scope or label.

The listener uses the maintained Hickory/rustls/QUIC APIs only. It offers TLS
1.3 with the single `doq` ALPN and no client-certificate requirement; there is
no custom or skipping verifier anywhere on either side. Inherited limits from
the maintained library are documented here rather than reimplemented:

- 5-second handshake timeout before a connection is accepted.
- 100 requests per connection, after which the connection is closed.
- A stream/request timeout (the bounded value used at registration, matching
  the other encrypted listeners); a connection that goes idle is closed.
- Early data / 0-RTT is explicitly disabled; no query is accepted as early
  data.
- Endpoint release is asynchronous in the pinned library; `stop` currently
  does not prove that the UDP port is immediately available for restart.

Not included: DNS-over-HTTP/3, DNSCrypt, per-client encrypted IDs, and any HTTP
management or UI claim for this listener. Like the other encrypted listeners, it
is operator config only.

## Same-path certificate rotation (DoT / DoH / DoQ)

An operator may rotate the server certificate and private key **in place** at
the exact `cert_path`/`key_path` already selected for each enabled listener,
without a restart, a rebind or a config edit. There is no new file format, CLI
flag, HTTP route, ACME/issuer integration, trust-store change or dependency.

Procedures:

1. Replace the certificate and private key files **at the already configured
   paths**, preserving the protected custody the startup check requires
   (regular file, no symlink, bounded size, private key mode `0600`) and keeping
   the same DNS identity in the leaf certificate. Write both files completely
   before signalling; there is no partial-write tolerance.
2. On Unix, send `SIGUSR1` to the worker, or call
   `DnsServer::reload_certificates().await` directly. `SIGHUP` is unchanged and
   remains the config/policy reload trigger; it does not rotate certificates.
3. The operation re-reads the fixed paths from the **currently authoritative**
   config and revalidates every enabled listener with the same maintained
   protected-custody, X.509-validity and key-match checks used at startup. Only
   after ALL candidates pass does it publish one immutable certificate set in a
   single write lock. Any bad candidate rejects the entire operation: live
   identities, durable bytes, policy revision, both generation counters and
   status are unchanged.
4. Operationally, verify a fresh full handshake with the new trust root and
   confirm the old root no longer verifies a fresh connection. `SIGUSR1` is
   logged as applied or rejected; there is no management/UI confirmation.

Semantics and limits:

- One shared resolver adapter serves all three listeners. The pinned TLS
  versions, ALPN (`dot`, `h2`, `doq`) and disabled QUIC 0-RTT settings are kept
  verbatim; no `ServerConfig` is rebuilt and no socket is rebound.
- Existing connections keep the TLS state they negotiated. Full fresh
  handshakes use the latest identity. TLS 1.2 resumed sessions may retain the
  prior identity because rustls serves resumption from its own session store
  and does not reconsult this resolver; resumption is deliberately left
  enabled. No forced session revocation, blanket resumption disable or custom
  session-cache framework is claimed.
- Paths, binds, enablement, household identity and policy are not changed by
  rotation; changing any of those remains a transport change handled by
  `reload`/restart. An identical candidate is simply revalidated and swapped in
  without advancing any counter or fingerprint.
- No certificate bytes are persisted. On restart the operator files at the
  configured paths are authoritative again; there is no stale-certificate
  runtime fallback. Disabled listeners and a config with no encrypted listener
  rotate as a safe no-op.

## Optional DNS management consumer

`--dns-management <FILE>` is OFF by default and requires durable mode. The
private options file uses the same owner-private origin/credential/CA pattern
as the controller pull; no secret is accepted on the command line. One bounded
cancellable task reads desired list/service settings over verified HTTPS,
compiles them with the current local settings, and reports a worker
observation back. It never opens a listener, claims enforcement or canary
status, or fetches a URL the operator did not configure.

Applied management version/digest, validated config and bounded refresh
receipts live in the one durable bundle. Management version and digest are
independent of policy revision/publication, the bundle generation and the
filter generation: a management commit advances only the bundle generation
(and the filter generation when material identity changes). Identical desired
configs make no write; receipt commits are bounded. Remote settings cannot
change local bind paths, cache paths, CA/trust, upstreams, device mapping,
local file lists or the household baseline; local/remote id collisions and
aggregate bound violations are rejected. Missing or invalid downloads,
authentication, digest/schema/version errors leave the applied answer, disk
and original policy age untouched. Status reports download state and applied
digest/generation separately, with redacted bounded errors.

### Cross-server contract verification

The worker tests use a local HTTPS mock of the accepted wire DTOs. A full
cross-server run uses the server crate's real router and migrated test database
with `SQLX_OFFLINE=true DATABASE_URL=<throwaway PG> cargo test -p vantyr-server
--locked --offline dns_management`. To exercise the worker against it: issue a
scoped `read_dns_management`/`report_dns_status` credential for one gateway,
write the worker options file (origin, owner-private credential and CA), patch
a desired list config through the admin API, then launch
`vantyr-dns --config <cfg> --state <state> --worker <id> --dns-management
<options> --subscriptions <settings>` with a reachable HTTPS list URL. Verify
the answer on UDP/TCP, read the server's status view for the reported applied
version/digest and refresh receipts, restart the worker offline from its bundle
and confirm the original age is preserved. No live public provider is needed;
use a test HTTPS endpoint and the vetted production fetch path.

## Independent counters and scheduled subscriptions

If persisting or removing the managed-cache locator fails, the already durable
bundle and live filter remain usable. A bounded diagnostic appears in runtime
and management status; restart may lack the fetcher's cache binding until that
filesystem problem is repaired. The worker does not freshen content timestamps
or claim healthy cache recovery in that case.

The one durable bundle carries three independent counter spaces:

- `policy.revision` / `policy.published_at` — the household/controller policy
  space. **List refreshes never touch either value.**
- `bundle_generation` — advances on every durable commit (policy change,
  local reload or list refresh). It is the store's monotonic high-water mark.
- `filter_generation` — advances only when the applied list material content
  actually changes. Identical re-downloads are idempotent: no new generation,
  no disk write.

`--state-status` prints all three separately. Every current bundle must carry
all three counters; a bundle with a missing, partial, impossible or inconsistent
set is rejected before a listener exists. There is no legacy counter migration
or repair on load, and a generation overflow is an explicit error rather than
a wrap.

### Explicit stopped-writer derivation repair

A bundle written by the historical compiler can carry a derivation that the
current compiler reproduces differently from the same exact source bytes: the
old bounded diagnostic list dropped a fatal entry before it could be counted.
Startup keeps rejecting such a bundle; there is no on-load repair. With the
writer **stopped** (a procedural precondition, not a tool-managed lock), an
operator may run:

```
vantyr-dns-filter-repair --check <state-file>   # read-only report
vantyr-dns-filter-repair --apply <state-file>   # explicit transition
```

`--check` reports whether the derivation differs and the before/after counters
without writing anything. `--apply` acts only when they differ: it recompiles
the exact persisted bytes (no source fetch and no file reload) and replaces
only `policy.filter.derivation`. It advances `bundle_generation`,
`filter_generation` and the envelope `highwater` by **one each**. This is a real
generation change, not a silent repair: policy revision and publication, the
whole config and policy/history, CAS-visible management state, source bytes and
metadata, and the original `saved_at` are carried through untouched. The exact
original bytes stay in a sibling `0600` backup. A derivation that already
matches is a no-op: no write, no backup and no counter change.
If the backup succeeds but replacing the state fails, the original backup is
retained and blocks another apply. Inspect both files while writers remain
stopped before manually resolving the failed transition. A bad hash,
config drift, missing counter, counter overflow, existing backup, non-private
file or symlink is refused with the state untouched.

An **explicit** `--subscriptions <FILE>` (durable mode required) enables a
single cancellable integrator loop that reuses the accepted
`vantyr-network-subscriptions` fetchers. The small settings file holds source
ids, HTTPS URLs, formats, enablement, intervals, required operator metadata, a
cache directory and an optional trusted CA — never bytes. Each candidate is
compiled with the maintained parser for its configured format before the cache
promotes it. The integrator then assembles ALL current enabled sources plus
the local service catalog, compiles within the 32 MiB aggregate bound and uses
the same material path as a local reload. No URL is fetched without that opt-in
and no provider is bundled.

A clean installation has no applied bundle and no cache: startup performs ONE
bounded verified fetch/compile before binding, and fails closed if material
required by the local configuration is still missing. A valid bundle restart never fetches or revalidates
a cache before serving — a missing, corrupt or URL-mismatched cache is
quarantined per source with a bounded diagnostic and a bounded retry, while
the applied bytes and original publication age are served immediately.

The canonical `Arc<DnsServer>` returned by `start_durable_with_subscriptions`
must be kept for the runtime lifetime; `stop_shared()` cancels and awaits the
integrator task before consuming the listener. Manual refresh requests touch
only the named source; cooldowns and configured intervals remain in force.
Material candidates carry the bundle generation observed at preparation time;
a concurrent reload/controller commit invalidates that basis and the integrator
rebuilds from current settings within a bounded retry count.

Download state is not enforcement state: `DnsServer::subscription_status()`
reports per-source download status/checked time/error alongside what DNS
actually applied (generation, filter identity, applied time, last combined
error). A failed download, bad syntax, empty/oversized candidate, redirect,
429/503 or TLS failure leaves that list's last-known-good rules enforced and is
reported on the list only, until its next successful refresh. The applied
`last_error` means that a configuration or new list content could not be
applied; it clears when one is. On restart the bundle is authoritative even if
the cache or config changed while down.

A managed configuration edit never waits for a list. Sources whose id, URL and
format are unchanged keep their downloaded content, due time and backoff, and
are not downloaded for the edit. A new or changed source is downloaded once; if
that fails, everything else is applied, the list contributes no rules and its
status is `unavailable` with the reason. A changed URL or format never reuses
the rules of the previous one. If all lists together exceed the rule or byte
bound, the lists that do not fit keep their previously applied content
(`failed_with_last_good`), or contribute nothing when they are new. An edit that
cannot be applied is retried twice at once, then after 10 s doubling to 5 min.

## Operator-local source admission (opt-in)

Both gates are off by default and neither is exposed through the management
DTO. `admission.enabled` applies one maintained `ratelimit` 2.0.0 token bucket
per derived source subnet (QPS/burst, hard key cap, fail-closed when full). The
subnet key comes only from the accepted socket IP, using its own prefix
settings; it never feeds the exact-IP/CIDR device mapping, infers an identity,
or reads a forwarding header. A bucket is recycled only after idle time at
least the larger of the configured idle and one full quota refill plus a
second, so an idle cell cannot hand out a burst the maintained limiter had not
yet earned. Settings and buckets live with the listener: controller compilation
preserves the settings, and local reload rejects changes until restart. Older
bundles omit the fully default block byte-for-byte.

For an explicit opt-in, add this block to the operator configuration (the
numeric values shown are the defaults):

```json
{
  "admission": {
    "enabled": true,
    "queries_per_second": 50,
    "burst": 100,
    "prefix_v4": 24,
    "prefix_v6": 64,
    "max_keys": 1024,
    "idle_secs": 300,
    "whitelist": [],
    "any_guard": true
  }
}
```

The independent `admission.any_guard` refuses ANY queries only in the
catalog/upstream fallback, after policy and synthetic rewrites/suppressions.
Operator exact rewrites, list rewrites/suppressions, sinkhole denials and
SafeSearch ANY answers keep their existing behaviour. An operator CIDR
`whitelist` bypasses admission only; household policy still evaluates every
query that is not refused. Pre-policy refusals emit one truthful observation
with no device, revision or filter evidence; the ANY guard records the real
evaluated policy revision plus an explicit reason token.

Dependency limitation, stated plainly: the pinned `ratelimit` 2.0.0 crate has
no `SECURITY.md`, no published security contact and no support window or future
maintenance guarantee. Its primary-source maintenance evidence (recent fixes,
CI and an October 2026 maintenance signal) is not a support commitment. The
worker keeps the dependency edge exact and its use narrow; a future
unsupported or unresponsive upstream is an adoption risk to revisit, not a
claim of guaranteed maintenance.

## Scope and limits (honest)

- Local-disk state is unauthenticated local durability. No gateway credential,
  controller ack, canary or "verified/protected" UI claim is implemented here.
- There is no HTTP control API in the worker; local control is the library
  `reload` method and SIGHUP only. The only outbound route is the read-only
  controller pull above. Host resolver, router, DHCP and firewall settings are
  never changed.
- Bounded runtime events exist in `vantyr-network-runtime` but are **not**
  wired into this worker in this slice; decision observations are a small
  in-process ring, not a durable event store.
- Scheduled downloads are opt-in and use only public HTTPS URLs the operator
  configured; there is no HTTP management API, UI badge or "safe" claim, and
  no host resolver/DHCP/firewall/CA-trust change. ABP Unicode/IDN rules are
  rejected by the accepted upstream adapter with a diagnostic (hosts-source
  IDNA is supported); no exhaustive service catalog is shipped.
- Alias inspection covers CNAME, differing-owner A/AAAA answers and
  SVCB/HTTPS targets, including AliasMode/ServiceMode root-target handling.
  SVCB/HTTPS IPv4/IPv6 hints are checked against configured bogus IPs first.
  Disabling IPv6 strips AAAA data and IPv6 hints in every section, removing
  the hint's mandatory reference while preserving unrelated parameters. DNAME, other
  redirection mechanisms and TSIG-signed queries remain out of scope. RD/CD
  are preserved on every response path; multiple A/AAAA records per owner are
  retained.
- The config reader is capped at 64 KiB; all collections and string lengths
  have hard bounds. Non-loopback binds require explicit opt-in and stay
  private.

## Tests

`cargo test -p vantyr-network-dns` covers real UDP/TCP filtering, alias chains,
upstream cache/outage, mapped-IP handling, atomic reload with consistent
answers and revisions, whole-version reads under concurrent queries/reloads,
rejection of invalid/stale/foreign/bind-changing candidates, injected
persistence failure, bundle restart with unchanged publication age, stale-age
fail-closed, no-listener-on-corrupt-state, and real-process restart/SIGHUP.
`cargo test -p vantyr-network-dns --test it filter_runtime` adds real UDP/TCP tests for
hosts/ABP blocks and exceptions, `$important`, selected service exact/suffix
coverage, truthful evidence, alias-target blocking, explicit unsupported query
types, whole-version concurrent reload, missing/malformed/unsupported/oversized
candidate rejection, restart from persisted bytes, controller-pull material
preservation, and the typed material seam.
`cargo test -p vantyr-network-dns --test it subscription_dns` adds real verified-TLS
list-server tests for first-boot fail-closed, 200/304/changed-200 behaviour,
bad/outage responses, counter-space separation, offline restart, persist
failure retry, idempotent refreshes and baseline authority.
`cargo test -p vantyr-network-dns --test it generation_migration` covers strict rejection
of missing/partial/impossible/mixed/zero/overflow counters and on-disk material
tampering. `cargo test -p vantyr-network-dns --test it controller::` adds real-TLS mock-controller
tests: the exact read-policy request/contract, scoped bearer custody, digest
and outer-field mismatch rejection, bad-CA/plain-HTTP rejection, 401/404
outage preservation, unsupported person/category policies, idempotent and
conflicting same-revision pulls, lost-ack restart with an unchanged stale age,
concurrent local reload versus controller pull, and a cancelled/joined poll
task. No test uses privileged ports, raw secrets in logs or host network
configuration.

Remaining gap (deliberate): the controller has no acknowledgement endpoint or
verification path yet. A locally applied policy is not reported as applied or
enforced to the controller, and no canary boolean exists. Report/verification
integration is separate follow-up work.
