# Proxy backend requirements and evidence

> Scope update, 2026-11-30: the default product is normal Wi-Fi + DNS + UniFi
> inventory/traffic visibility. See [the accepted roadmap](network-agentless-roadmap.md).
> Earlier portal, RADIUS, trust and inspection milestones below are historical
> or optional advanced work, not prerequisites for the new default flow.

Assessment date: 2026-11-27. Source baseline: `3770e69c`.

This is a backend work register, not a deployment or completeness certificate.
The worker is an authenticated, destination-allowlisted HTTP/1 forward proxy
and CONNECT gateway. Installing a binary does not configure client routing or
trust. The server lifecycle contract is in
[proxy-management-integration.md](proxy-management-integration.md); worker
configuration and inspection boundaries are in
[the worker README](../crates/network-proxy/README.md).

States distinguish **bounded** (implemented under the stated restrictions),
**partial** (related machinery exists but the whole requirement is missing),
**missing**, and **candidate** (unvalidated work). Existing acceptance evidence
is inherited from the baseline; a source review is not a newly executed test.
P0 protects current traffic and shutdown; P1 makes daily operation observable
and recoverable; P2 adds protocol, policy and performance breadth. All remain
backend work; no frontend acceptance is implied.

Managed parental inspection is the primary product outcome. Existing explicit
inspection opt-in and default-off behavior remain safety boundaries during
implementation, not a reason to treat opaque tunnels as a completed product.
The intended setup automates controller connection, exact network selection,
reachability checks, configuration and recovery while keeping device trust
enrollment an explicit technical prerequisite. Parents should not manage CA
files manually. Controller API authentication and device trust are separate.

The pure runtime-control contract and reserved 0091 schema now have a bounded
foundation: closed desired/report types, scoped epoch/replay rules and policy-pin
pruning support. Independent source review findings were corrected; 16 focused
unit cases, two private-PG schema/pruning cases and strict runtime-crate lint
passed, with final root projection checks documented in the continuation.
Authenticated runtime service transactions, full-policy delivery, generation
shutdown/join, health/coverage and device trust remain separate requirements.
There is no runtime endpoint or automatic scope grant in this foundation.

## Runtime policy delivery precursor

The strict delivery and policy-reference precursor has bounded assembled source,
compiler and regression acceptance. The composed 268-name run passed 267 cases
with one SQLx setup timeout before its body; that unchanged case passed in a
separate run. Pure delivery21 and existing control16 passed separately. See the
continuation for original results and audit limits; no fresh full268 or strict
server-lint result is claimed.

Typed delivery preserves original policy time, scope, digest and bounded wire
budgets. Private same-transaction proofs reuse live authority validation and the
minimum of server cap, policy staleness and approval expiry. Inventory and origin
planning include expired runtime pins. This does not implement operational
SET/RENEW/unpin, Admin remediation, prepared worker activation, TLS/control or
coverage. Future assignment admission must enforce its resulting reference union
and retain an authorized reduction path.

## Generation stop and cleanup

The root lifecycle slice now reserves before startup/bind, retains cleanup on
the existing runtime across cancellation/failure, closes admission and active
connection I/O, keeps observation expiry until final seal/discard, and releases
an address only after positive retained-join/drainage proof. Pending/failed
cleanup cannot acknowledge Disabled or permit replacement binding. Internal
Rama connection-task outcomes and process-owned authority clients remain
outside that proof.

Fresh root validation passed 250 policy/proxy tests across 11 targets in one
run, including all 30 lifecycle cases and four unchanged observation tests,
plus strict all-target proxy Clippy. The original broader run failed on excess
loopback origin counts. A socket-only trace showed unmatched external accepts;
the correction isolates only the 17 integration fixtures on distinct loopback
addresses with exact pins, preserving counters, assertions and parallelism.
Earlier failures and separate diagnostics remain preserved. This closes the
bounded library lifecycle slice, not runtime-control, reporting, health,
installed trust or full product acceptance.

## Complete typed policy configuration carry

The worker Config now carries an optional complete typed Policy and preserves
its original publication timestamp through parse, validation and policy_at.
Legacy None serialization omits the member and retains its 64 KiB raw limit;
Some uses a 128 KiB raw envelope with independent 64 KiB canonical-policy and
local-configuration limits. Duplicate typed maps, invalid rule layers and
unknown schedule timezones are rejected before use. Shared canonical HTTP
validation uses the maintained worker URI adapters.

Root validation passed all 220 tests across 11 targets in one two-crate run,
plus strict all-target Clippy. This includes 14 carry tests and two URI contract
tests. No server delivery writer, live approval resolver, generation shutdown,
trust installation or public protected-policy publication follows from Config
carry. Those interfaces remain required acceptance work.

## Protected policy authoring API

The [household authoring contract](network-policy-authoring-api.md) is accepted
locally after fresh security and root integration review. Strict nested HTTP
inputs, exact approval carry, current-origin checks, CAS, inventory/ledger
validation and explicit gateway pins passed a composed 215-case root run.
Approve/revoke/detach and managed disable save revisions without claiming apply
or enforcement. Dynamic runtime application and device trust remain open.

## Network alert integration

The paired storage/account foundation and source intake/retention now have bounded
assembled acceptance. Existing DNS/proxy ingestion performs transaction-bound
source admission, persisted-row projection, replay protection, matching and
privacy cleanup. Canonical observed-host validation follows each source's retained
contract; strict rule validation remains separate. Catalog evidence is server-owned.
Migration 0095 pairs these hooks with forward guards and catalog generation tracking.

Fresh assembled review and compilation passed. The 319-case run reached every
name with 316 passes and three failures; those unchanged cases passed in a separate
three-case run. This does not constitute a fresh 319-case pass. The actual-module
frontend fixture separately passed four Bun phases through the new privacy hook.
See the continuation checkpoint for exact receipts and failure history. Server
warnings remain, and no strict-server-lint claim follows.

Foreground privacy shortening remains immediate. Background work has bounded
history/source selection, separate cascade caps and cursor progress past measured
over-cap households. No alert management route, destination registry or external
dispatcher is enabled. The complete parent configuration-to-owned-sink flow remains
required; the frontend fixture does not prove populated-history erasure.

Parent-configured keyword, URL and blocked-category alerts are required through
the existing alert history and notification flow. Existing agent alert support
does not establish DNS/proxy integration. Network rules need household/device
scope without inventing agent or current-person identity. Matching is limited
to observable, retained privacy-safe fields; opaque HTTPS and DNS cannot expose
page paths or content. Category alerts must distinguish known category evidence
and blocked decisions. Replay deduplication, bounded matching, cooldown, durable
delivery/retry, permission isolation and an owned notification sink test are
acceptance requirements. Exact API and implementation ownership are pending the
source audit; no real external notification is sent during this work.

## Feature register

| ID | Priority | Requirement | Baseline state and implementation | Required acceptance evidence |
|---|---|---|---|---|
| PX-01 | P0 | Explicit authenticated HTTP/1 forwarding | Bounded: `server.rs`, GET/HEAD/POST/PUT/PATCH/DELETE/OPTIONS; no public open-proxy mode | Real origin payload/method tests, denied request causes no origin contact |
| PX-02 | P0 | Opaque CONNECT with egress before success | Bounded: Rama eager upgrade, configured host/port approval, first-byte and idle budgets | Echo through pinned socket, failed dial never returns 200, shutdown closes tunnel |
| PX-03 | P0 | Credential lifecycle and current identity | Bounded: static bootstrap OR explicit central mode; current origin/binding/device/assignment checks, personal device issuance only | Worker plus server issue/sync/revoke/sign-out/remap tests; never infer person from IP |
| PX-04 | P0 | Current single-use session evidence | Bounded: scoped command receipts, atomic consume, immutable snapshot and generation recheck | Concurrent replay has one success; malformed/duplicate/stale/foreign receipt denies before egress |
| PX-05 | P0 | Destination and address safety | Bounded: explicit exact host/port destinations, one checked candidate stream, loopback pins only, private/translation rejection | Hostile resolver/literal/mapped-address cases and observed dial count; no unchecked second lookup |
| PX-06 | P0 | Message framing and intermediary headers | Partial: request/response hop stripping and malformed Connection rejection verified on ordinary and inspected HTTP; trailer and broader framing contracts remain open | Raw loopback request/response, Connection nominations, ambiguous framing, credentials absent at origin |
| PX-07 | P0 | Bounded admission and stalled streams | Bounded: no queued socket admission, header count/buffer/time, request size, body progress and write progress limits | Saturation then recovery, slow request/response/readers release permits; document progress versus whole-transfer deadlines |
| PX-08 | P0 | Shutdown and process ownership | Bounded: Unix SIGTERM/SIGINT handlers installed before bind, explicit library stop, refresh task aborted/joined on startup failure and shutdown | Real process SIGTERM/Ctrl-C exits normally, no accepts after stop, no orphan refresh on startup error |
| PX-09 | P0 | Opt-in inspected TLS | Bounded: named credential scope, dedicated protected CA, normal upstream roots/name/validity, exact SAN/SNI, no opaque fallback | Bad CA/name/leaf/SNI fails closed; default stays opaque; no ambient key logging |
| PX-10 | P0 | Inner inspected authority integrity | Bounded: exact host/port and HTTPS scheme, one valid Host, URI agreement, nested CONNECT rejection; IPv6 parser unit coverage only | Valid explicit port and IPv6, wrong host/port/scheme/duplicate Host and nested CONNECT cannot send origin HTTP |
| PX-11 | P1 | HTTP metadata and diagnostics | Partial: bounded volatile observations and accepted server intake; actual worker upload and terminal transfer outcomes remain open | Bounded secret-free events, request outcome and terminal body/tunnel outcome distinguished, dropped-event counters |
| PX-12 | P1 | Scoped history and statistics | Bounded server intake/history/stats and actual frontend-module HTTP checks accepted; actual worker uploader remains required | Retention, household isolation, unknown identity and incomplete history, counters reconcile with controlled requests |
| PX-13 | P1 | Health, readiness and coverage evidence | Missing worker health/coverage endpoint; API truthfully reports unverified | Liveness distinct from authority freshness/readiness; independent canary and no-worker paths never claim coverage |
| PX-14 | P1 | Configuration reload and acknowledgement | Partial: private bounded startup config; central credentials refresh separately, no worker config hot reload | Validate entire candidate, publish atomically or preserve prior config, explicit delivered/applied revision and failure reason |
| PX-15 | P1 | Restart and credential authority recovery | Partial: config reloads on restart; central snapshot is memory-only and stale/unreachable authority denies | Kill/restart, malformed config, unavailable/recovered authority, no bootstrap fallback or reuse of consumed evidence |
| PX-16 | P1 | Packaging and unattended service operation | Partial: binary/help/check-config; no accepted install/service/upgrade contract | Unprivileged installation, protected paths, signal shutdown/restart, rollback, no implicit routing/trust changes |
| PX-17 | P1 | Repeatable load and resource evidence | Partial: dependency-free loopback load/recovery fixture added; no probe execution or measured baseline yet | Bounded local workload, warm/cold/auth failure/stall cases, machine and parameters recorded, no household-speed claim |
| PX-18 | P2 | HTTP connection reuse | Partial: authority client is pooled; ordinary origin path establishes a connector per request, no accepted origin pool | Maintained pool partitioned by validated destination/security generation, bounded idle count/lifetime, revalidation after DNS/policy change |
| PX-19 | P2 | Shared HTTP object caching | Missing; DNS caching is unrelated | Maintained HTTP cache policy, RFC 9111 freshness/Age/Vary/validators/304/private/no-store/auth/cookie isolation; size/entry caps |
| PX-20 | P2 | Disk cache and recovery | Missing | Protected bounded store, atomic entries, eviction and corruption recovery; no sensitive object reuse between scopes |
| PX-21 | P2 | Stale serving, collapsed misses and invalidation | Missing | Explicit stale policy preserving must-revalidate and authorization, cancellation-safe shared fetch, scoped purge and race tests |
| PX-22 | P2 | Parent proxy and peer routing | Missing | Explicit authenticated/TLS-verified peer configuration, no credential passthrough, approved destination preserved, bounded retry without unsafe method replay |
| PX-23 | P2 | Peer selection and cache coordination | Missing | Maintained peer protocol adapter, health/failover/load distribution evidence, loop avoidance; never unchecked direct fallback |
| PX-24 | P2 | Policy selector breadth | Partial: exact/suffix domain profiles and accepted shared policy core; URL/path/header/method/time/network/user selector publication is incomplete | Typed scoped selectors, deterministic precedence, bounded evaluation, current identity and no source-IP person attribution |
| PX-25 | P2 | Authentication scheme breadth | Partial: scoped Basic proxy presentation, central current credentials/evidence; no enterprise challenge/helper schemes | Maintained auth adapters, bounded external helper calls, origin/peer credential separation, replay/expiry tests |
| PX-26 | P2 | Rate, bandwidth and fairness controls | Partial: concurrency bounds only; no per-client quotas or byte-rate shaping | Maintained rate primitives, bounded state, fair cancellation, honest 429/admission semantics and tunnel accounting |
| PX-27 | P2 | Encrypted client-to-proxy listener | Missing (HTTP CONNECT protects tunnel payload, not outer Basic credential transport) | Explicit TLS listener, protected operator cert/key, normal client validation and atomic rotation; no silent trust installation |
| PX-28 | P2 | HTTP/2, extended CONNECT and WebSocket | Explicitly unsupported: current h2 505 and upgrade 405; opaque tunnel may carry arbitrary end-to-end protocols | Maintained protocol integration, flow control and upgrade ownership, equivalent auth/egress/body bounds, downgrade tests |
| PX-29 | P2 | Content adaptation and malware scanning | Missing | Maintained external adaptation protocol, bounded preview/body, protected service transport and fail-closed error policy |
| PX-30 | P2 | Response filtering, rewriting and custom error pages | Partial: neutral static errors only; no configurable adaptation or response policy | No secret/request reflection; maintained sanitization/parser, framing preserved, policy revision and cache interaction tests |
| PX-31 | P2 | Multi-listener, reverse and transparent modes | Missing; explicit proxy only | Separate explicit mode contracts, preserved origin/client trust boundaries, platform-specific evidence; no host configuration as side effect |
| PX-32 | P2 | Additional application protocols | Missing protocol gateways; opaque CONNECT is not protocol-aware FTP/mail support | Maintained adapters with same destination/auth bounds, declared protocol limits and interop tests |
| PX-33 | P2 | Advanced TLS policy and rotation | Partial: exact scoped expiring opaque exceptions; no live CA/leaf rotation control, mTLS listener, staged peek decisions or revocation enforcement | Explicit security decisions, protected key lifecycle, old/new handshake boundary, no expanded default interception |
| PX-34 | P2 | Multi-process and operating-system tuning | Missing runtime worker coordination and socket/QoS control contract | Explicit platform support and bounds, shared state consistency, restart/failure evidence; no host firewall changes |
| PX-35 | P2 | Router redirection and source-address transport | Missing router cache coordination and trusted ingress protocol; client address is never identity | Explicit trusted peer boundary, spoof rejection and platform interop; separate operator cutover authorization |
| PX-36 | P2 | External selectors, rewrite helpers and cache identifiers | Missing helper protocol/lifecycle and cache-key transformation contract | Maintained adapter, bounded child process/calls/queue, fail-closed policy, cache collision isolation and cancellation tests |
| PX-37 | P2 | Management telemetry protocols | Missing management query/metrics transport; tracing is not an authenticated management service | Read-only scoped bounded metrics, secret-free labels, limited cardinality and authenticated management isolation |
| PX-38 | P2 | Resolver configuration and diagnostics | Partial: maintained system resolver or injected test resolver, approved pinned destinations; no worker resolver configuration/status contract | Explicit resolver bootstrap/trust/timeout/cache controls and failure recovery without unchecked lookup fallback |
| PX-39 | P2 | Complete forwarding interoperability | Partial: maintained framing and basic method forwarding; conditional/range/Expect/informational/trailer and pipelining contracts not exhaustively accepted | Actual socket interop cases, exact forwarded payload/headers, cancellation and unambiguous terminal framing; no unsafe request replay |
| PX-40 | P0 | Per-request inspected URL policy | Partial: shared host/path rules evaluate every decrypted request; central credential/device/assignment freshness and captured evidence are rechecked; full policy publication/pull and independent live session revocation remain open | Each decrypted request uses exact validated origin/path and current applicable scoped policy; blocked URL never reaches origin; revoked/stale session denies |
| PX-41 | P1 | Useful, privacy-preserving inspected URL evidence | Partial: privacy-bounded server intake and volatile worker producer accepted; composed uploader remains unrun | Method/origin/path and policy outcome; redact query values by default, exclude auth/cookie headers and bodies; bounded retention/drop counts, household/current-identity isolation |
| PX-42 | P1 | Managed device trust enrollment and recovery | Partial: protected CA/signing primitives; no accepted automated device enrollment/control contract | Device-specific authenticated enrollment, public trust material only, explicit OS/platform support and acknowledgement, renewal/revocation/reinstall recovery without parent CA-file operations |
| PX-43 | P0 | Honest inspection coverage and unsupported apps | Missing full coverage diagnostics | Distinguish observed decrypted HTTP, opaque exceptions, pinned/unsupported clients, QUIC/encrypted DNS/direct bypasses and unavailable workers; never infer all traffic visible |
| PX-44 | P1 | Controller-assisted network provisioning | Bounded adapter: verified-TLS writes, discovery-only scope and guarded recovery passed 78 tests; durable server orchestration remains candidate | Official supported endpoint/schema, API key custody, exact selected network, preserved unrelated fields/split DNS, TLS-verified mock controller, readiness and conflict-aware rollback |
| PX-45 | P1 | One-operation provisioning orchestration | Missing durable backend plan/apply/verify/recover lifecycle | Capability preflight, explicit scope, port53/IPv6/reachability, stale-plan rejection, idempotency, bounded audit and rollback; only supported controller fields, separate device trust workflow |

### Supported controller setup seam

The official versioned controller schema documents network `PUT` and
`ipv4Configuration.dhcpConfiguration.wpadUrl` for gateway-managed IPv4 DHCP
server networks. Switch-managed DHCP does not document that proxy discovery
field. This enables a bounded DNS plus proxy-discovery setup candidate; it
does not enforce routing or install device trust. Preserve an existing WPAD
value unless replacement is explicitly approved for that exact network.

PAC delivery must use fixed content generated from declared validated proxy
endpoints, with no embedded credential, token or private key. Clients can
ignore PAC, and secure destinations often reveal only their origin to PAC
logic; full inspected URL evidence requires the separate trusted TLS path.
Proxy authentication bootstrap must still fit real clients without exposing
an open proxy or distributing shared secrets in discovery content.

The supported update DTO differs from the read DTO. Retain unrelated valid
update fields, remove known read-only metadata, and reject unsupported shapes
instead of blindly echoing arbitrary read documents. The documented endpoint
has no accepted conditional-write/CAS contract. Pre-read, post-read and local
serialization can detect many conflicts but cannot exclude a concurrent
external edit during the write. Such outcomes must remain uncertain and
require guarded verification/compensation, never unconditional rollback.

## Implementation sequence and adoption gates

1. Close concrete P0 protocol and process defects before adding a cache or
   widening transport support. Keep tests at real socket/TLS/process seams.
2. Prioritize per-request inspected URL policy, bounded secret-free worker
   observations and managed trust enrollment. Do not accept opaque CONNECT
   as the parental-control outcome. Add recovery/load fixtures.
   Define event completion, clock, drop and scope semantics before server
   ingestion; coordinate shared DTO/runtime/migrations with their owner.
3. Implement a real bounded controller write transport only for documented
   supported operations. Test against a TLS mock controller with full
   unrelated-field preservation and conflict-aware rollback. Network selection,
   verification and recovery must precede live application; no live controller
   or host network change is authorized by implementation work. Do not invent
   proxy/firewall/CA-install controller endpoints or confuse an API key with a
   parent's account password.
4. Evaluate maintained origin pooling and HTTP cache policy/storage components
   against the pinned Rama request/body/connector APIs. There is no cache layer
   in the current `rama-http` layer module. Do not substitute a generic TTL map
   for HTTP semantics or let pooling bypass address/policy revalidation.
5. Establish explicit config-control publication before policy selector,
   listener/peer and adaptation expansion. Publish supported capabilities and
   rejection reasons instead of accepting inert configuration fields.
6. Add broader protocols and optional platform integrations only with suitable
   maintained components, explicit opt-in, and the same security gates.

New dependencies require official API/maintenance/security review, exact pin
and lockfile review, compatibility evidence and a justified narrow adapter.
Do not write an HTTP cache, HTTP parser, TLS engine or cryptography to bridge a
missing dependency seam. An adoption blocker must name the incompatible seam
and alternatives assessed, rather than claim no library could ever fit.

### Cache component assessment

The official [http-cache-semantics 3.0.0 API](https://docs.rs/http-cache-semantics/3.0.0/http_cache_semantics/)
offers freshness, Vary, authenticated-response and revalidation decisions. It
does not supply bounded object storage. Its
[manifest](https://github.com/kornelski/rusty-http-cache-semantics/blob/master/Cargo.toml)
declares passive maintenance, Rust 1.85 and `http` 1.x types. The worker uses
Rama-native request/header/URI types, so a compatibility adapter and security
regressions are required before adoption; merely adding the crate is not a
working cache.

The official [http-cache middleware project](https://github.com/06chaynes/http-cache)
also offers storage integrations and middleware adapters, including Tower.
Its current main branch and published documentation describe different default
backends; assess an exact released version, not a mixture. Current upstream
source has streaming support, while non-streaming managers buffer bodies.
Neither approach is accepted here yet: evaluate bounded body/metadata/entry
limits, repeated headers, shared-cache identity partitioning, cancellation and
unsafe-method invalidation through the existing validated connector first.
Persistent storage is outside the current implementation authorization. No
dependency, cache knob or cache-hit claim was added by this assessment.

## Evidence ledger

The baseline worker README and server integration document record accepted
focused gates, including the prior 99-test worker run and strict lint. They
do not prove all features above or a whole-workspace pass. Known boundaries:
established opaque tunnels are not retroactively revoked; inspected sessions
were bounded without a policy decision for every inner path in the first
foundation; the component batch below closes that inner-request gap. Shared PKI
recovery consistency is owned and validated separately. Default device policy and explicit authority remain
unchanged by this register.

The first protocol/process batch passed `cargo test -p vantyr-network-proxy --locked`:
65 library, five binary smoke, seven forwarding, 16 inspection, 17 integration
and 11 session-auth tests, 121 total, zero failed or ignored. Strict all-target
clippy and scoped rustfmt checks passed on the same source. Three HY4 workers
supplied disjoint candidates; lead review corrected layer composition, signal
registration, inspected scheme/header behavior and test ownership. A fresh
independent source review found no blocking defect in forwarding/lifecycle/load
scope; it did not review the inspected-authority changes. Its low-priority
fixture observations (fixed recovery delay and limited startup diagnostics)
remain follow-ups. A test pass does not remove those potential false-negative
paths or substitute for performance evidence.

The matching debug binary for commit `ac721eeb` passed the bounded loopback
fixture: 200/200 responses matched, six overload probes were refused without
origin egress, six recovery requests succeeded, and both owned processes shut
down cleanly with no forced cleanup. The run used bootstrap credentials and a
pinned synthetic authority; it does not establish inspected TLS, central-auth,
production throughput or stable peak resource usage. The single resource sample
is not a peak measurement. TLS/managed enrollment performance remains required.

## Managed inspection component evidence and remaining integration

The managed inspection component batch passed 158 proxy tests (98 library,
five binary smoke, eight forwarding, 19 inspection, 17 integration and 11
session-auth) and the unchanged shared-policy suite passed 24 tests. Strict
all-target clippy and scoped formatting checks passed. No doctest was run by
the selected-target proxy gate. Thirteen integrated HTTPS authority-to-worker-
to-inspected-origin tests cover positive and negative identity, freshness,
assignment, replay and path-policy behavior. Independent source review found a
personless-proof rejection; the correction and its real inspected regression
passed after root rereview. Two other failed assertions were fixture scope/
identifier errors; validation was corrected without weakening authorization or
precedence. This is component evidence, not assembled server publication,
managed device enrollment or whole-network acceptance.

Typed host-scoped HTTP path rules and a distinct CONNECT action share the
existing evaluator. CONNECT admission never invents a visited `/` path; an
applicable URL rule requires inspection instead of an opaque escape. Inspected
requests revalidate the original secret-free authorization against the current
authority snapshot and evaluate each inner path. Credential rotation, removal,
command loss, reassignment, snapshot staleness and original context expiry deny
the next request after the relevant refresh or expiry. This is not immediate
remote sign-out detection. A new CONNECT requires a fresh single-use receipt;
managed client renewal/reconnection still needs implementation.

Path matching canonicalizes a copy using the maintained URI implementation.
The forwarded request is untouched. Ambiguous encoded delimiters and encoded
dots are conservatively refused, including legal URLs that use encoded slash
parameters; this availability limitation is explicit and is not complete origin
normalization coverage. No query string, fragment, body or authorization header
is recorded. Paths can themselves contain application-specific sensitive data;
path collection is not proof that every secret can be recognized.

Current observation storage is bounded and volatile. It derives retention from
shared policy bounds, exposes drops/expiry, and always reports incomplete
history. An owned sweep expires idle records on a periodic interval of at most
60 seconds; access filters exact retention, and shutdown/drop discards records.
Physical erasure is scheduled work, not an exact instantaneous deadline. The
central durable ingestion/history slice now has scoped server implementation:
explicit proxy-only worker command, immutable reported identity provenance,
conflict-aware event and batch dedupe, saved household retention with count
caps, household-granted reads and bounded cursors. Its 13 pure tests, seven
PostgreSQL/HTTP tests and one corrected affected PostgreSQL/HTTP test passed in
separate authorized gates; this was not one green 21-test invocation. All-target
server check and strict lint passed. Two runner cleanup checks were uncertain;
separate later exact-container checks confirmed removal without rewriting those
reports. The read API is accepted for frontend wiring; actual frontend modules passed 47 assertions across 54 dashboard HTTP calls plus two synthetic reporter uploads. Worker upload,
queue/restart reconciliation and full runtime status/control are still required.

The accepted controller adapter implements a normally verified TLS PUT transport and
single-network guarded apply/verify/rollback. Only documented DNS override and
gateway DHCP discovery fields may change. Unsupported shapes fail closed;
external edits and unacknowledged writes can yield uncertain outcomes rather
than automatic compensation. Static discovery content contains no credentials
or trust material and is advisory. Durable secret custody, controller operation
APIs, PAC delivery, managed device trust provisioning/renewal/recovery and actual
device reports remain required. Controller authentication is separate from
device trust. The adapter passed 78 tests across six targets and strict all-target lint; assembled server/adapter strict lint also passed. An unrelated external edit between the last read and the full PUT can be overwritten without detection; this is not controller CAS. No live controller or host configuration has been changed.

Shared policy publication must eventually carry HTTP-only and person/exception
rules losslessly through the same engine, with coherent device-profile
assignment. Current server/DNS reject-only arms are temporary contract guards,
not final completion. Full parent workflow and coverage are unaccepted.

Validation must use the single shared lease/lock, existing target directories,
`CARGO_INCREMENTAL=0`, `--locked`, and sufficient free disk. Server commands
also require `SQLX_OFFLINE=true`; database tests require a separately approved
disposable database gate. Adapter execution used owned loopback TLS fixtures, not a live controller or server database. Main custody/setup and reporting composition candidates still require their own review and runtime gates.
