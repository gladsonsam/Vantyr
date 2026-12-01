# DNS settings expansion

This is a source implementation and validation record, not a deployment record.
The existing router remains the DHCP server. No live LAN, router, DNS listener,
certificate, or gateway was changed by this work.

## Setup screens

DNS lives at `/network/dns`. Overview links to filter selection, DNS servers,
devices, local records, and the existing router connection flow. The other tabs
are Filters, DNS settings, Devices, Local records, Blocked services, and Query
log. Block-page customization is under Advanced settings. The existing separate
block-page and gateway-details URLs continue to work.

- **Filters:** existing curated ads/threats, adult and gambling feeds; existing
  custom subscription URLs; new custom rules editor. Domain blocks, list
  exceptions, bounded hostname regex and the engine's supported `$dnsrewrite`
  forms use the existing filter compiler. Unsupported rules reject the update;
  the last working configuration remains active. This is not full AdGuard rule
  syntax compatibility.
- **DNS servers:** plaintext, verified DoH, DoT, DoQ and HTTP/3 upstreams;
  Quad9 encrypted preset; domain routes, explicit fallbacks, ordering and
  concurrency under Advanced. The current engine permits a fallback only for
  a plaintext primary. A primary group cannot mix plaintext and encrypted
  servers. Each group has at most eight servers; at most sixteen domain routes.
- **Access:** allowed/blocked IPs and CIDRs, per-address query rate/burst,
  limiter exemptions and ANY refusal. A block wins over an allow. Unrelated
  configuration updates reuse the same limiter buckets.
- **Devices:** household inventory selector, explicit IP/CIDR association or
  inheritance of an existing gateway mapping, upstream override, list filtering,
  query activity and SafeSearch override. Address association is weak evidence,
  never a verified person or session. Disabling lists does not disable household
  access rules. Activity exclusion covers the report queue and decision ring.
  Newly added, unassigned inventory devices are valid targets; no person assignment is required. Deleted inventory entries can be removed but cannot acquire new settings.
- **DNS answers:** IPv6 answer/hint stripping, optional gateway system hosts
  lookup, bogus-answer IP/CIDR rejection and a fixed custom EDNS subnet.
  ECS is off by default. Host bits are masked before transmission. One subnet
  is fixed for each resolver/cache instance; changing it creates a new cache
  generation. Incoming client options cannot select the cache context.
  Private reverse-DNS pools do not send the configured subnet. Automatic
  source-derived ECS is not implemented.
- **DNSSEC:** optional validation by the pinned Hickory resolver and its built-in
  trust anchors. Invalid or unverifiable recursive answers fail closed. Local
  records remain local. Shaped IPv6 responses do not retain an AD assertion.
- **Query retention:** versioned household age/count choices bounded by the
  process-wide privacy ceilings. Shortening applies immediately and on ingest,
  reads, statistics and the bounded idle-household sweep, including existing
  alert-payload retirement. Defaults remain seven days and 5,000 queries unless
  the operator configures different process ceilings. A count cap can remove
  observations before the selected age. Deleted data cannot be recovered by
  increasing a setting later.
- **Check DNS:** admin-requested gateway or configured-default-upstream lookup.
  Requests go to the selected authenticated gateway, expire after sixty seconds,
  and carry no caller-selected destination server. Gateway checks use its local
  test client and therefore its normal access/policy. The worker reports bounded
  answers, RCODE and elapsed time. These are worker-reported observations, not
  independent proof of enforcement or all-device coverage.

## Persistence and compatibility

The server and worker share the bounded DNS settings crate. New desired fields
are optional and omitted when unmanaged; old canonical fixture bytes remain
unchanged. All management mutations use household authorization and existing
CSRF/version checks. New narrow operations are `set/reset_upstreams`,
`set/reset_access`, `set/reset_device_dns`, `set/reset_answers`, and
`set/reset_custom_rules`.

Upstream, access, answer and per-device overrides capture the original gateway
settings. Editing retains that original baseline; reset restores it across
restart. A raw operator reload supplies a fresh baseline while retaining managed
choices. Managed device bindings do not rewrite household policy. Device DNS
catalogs partition the same configured response-count cache budget with root,
route and fallback catalogs, and register with the same clear operation.
Actual bound-address self-forwarding checks cover global and device upstreams
before durable publication, including ephemeral and wildcard listener binds.

Migrations `0116_network_dns_diagnostics.sql` and
`0117_network_dns_retention_settings.sql` add bounded diagnostics and household
retention choices. They do not change listener or router configuration. Deploy
server migrations/backend, matching gateway binaries, and frontend together.
An older gateway rejects fields it does not understand and keeps its last good
configuration; saving desired settings is not evidence that it applied them.

## Remaining parity work

This batch does **not** implement a standalone DHCP server or lease/reservation
management, DNSCrypt, encrypted-listener certificate/port setup from the UI,
optimistic stale-answer serving, automatic per-request ECS, DNS64, every AdGuard
filter modifier/record type, or all per-client encrypted-DNS identifiers.
The current resolver has no public stale-return/refresh seam. Adding optimistic
cache behavior requires a maintained cache extension with expiry, refresh,
shared-budget, cache-clear, DNSSEC and TLS-failure evidence; TTL minima are not
an equivalent. These gaps remain open, not represented by working-looking
switches. Existing router provisioning remains available from Overview.

## Validation

The implementation includes real UDP/TCP management tests for routing,
per-device selection, rate/access limits, custom rules, answer shaping,
DNSSEC failure, ECS masking/cache generation, self-forward rejection, baseline
restore and restart. HTTP/3 has real local QUIC requests with CA/name verification.
HTTP tests use a disposable PostgreSQL database for grants, stale versions,
selected-gateway diagnostic delivery/reports and retention pruning. Client
contracts check narrow changes and preservation of unrelated settings during
cache edits. Final test counts are recorded with the implementation commit.
No browser automation or production traffic changes are included in this record.

### Validation results

- Full family-dns library and integration run: **553 passed**, no failures or
  ignored tests. After the final address-binding and diagnostic-retry fixes,
  the affected library/management run passed **154 + 65 tests**. The two added
  cases bring unique worker coverage in this batch to 555 cases across runs.
- Shared settings crate: **3 passed**. Client contracts: **5 passed**.
- Server DNS run on disposable PostgreSQL: **82 passed, 3 failed**. All new
  management, diagnostics, unassigned-device activity and retention cases
  passed, along with the existing management/event worker end-to-end cases.
  The three pre-existing `dns_endpoint_verification_http_tests` failures were
  reproduced with the pre-change server binary: controller startup reports
  `SameRevisionConflict(1)`, the foreign-gateway rejection assertion fails,
  and the worker-report authorization assertion fails. A trial revision-setup
  adjustment did not resolve the endpoint suite and was reverted. These
  failures remain unresolved by this batch; no production validation was
  weakened to make them pass.
- Final dashboard production build, scoped dashboard lint and workspace Rust
  formatting check passed. Strict Clippy passed for the changed DNS library,
  binaries and integration targets, and all targets in the shared settings
  crate. The broader all-targets Clippy invocation also encountered the
  pre-existing eight-argument `challenge` fixture in the untouched
  `tests/endpoint_verification.rs`; that fixture was not rewritten.
- A final server all-test-target type check completed after the read-consistency
  adjustment to the privacy API. Existing server dead-code/unused warnings
  remain outside this change.

These counts combine named runs; they are not one workspace-wide test run.
There was no browser verification, release publication or live deployment.
