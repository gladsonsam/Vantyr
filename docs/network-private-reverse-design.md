# Private reverse-DNS isolation contract

Status: bounded runtime acceptance after independent review of the alias
bypass correction. Integrated in `ada98e25` and `b7dbcdb9`. No deployment claim.
The source batch builds on `4f7ce48b`. It gates UP-10 in the completion queue.

The omitted `private_reverse` field intentionally changes runtime behavior:
private reverse queries matching the reviewed registry are served locally by
empty authoritative zones, including when loading an older bundle. Stored
configuration bytes and digests remain unchanged through omitted serialization.
This is an explicit default policy change, not semantic compatibility, data
repair or a migration. No stored material is rewritten on load.

## Scope and precedence

The reviewed [IANA locally-served registry](https://www.iana.org/assignments/locally-served-dns-zones/)
was last updated 2025-06-16. This batch uses its 89 IPv4 and eight IPv6 reverse
origins, including the enumerated shared-address zones. It does not collapse
those origins into broader address catchalls. Forward `home.arpa`,
`resolver.arpa` and `service.arpa` entries are outside this reverse-only batch.
The checked-in origin table was compared in order against the official XML's
IPv4/IPv6 records: exact 97-row match. Registry XML SHA256 on 2026-11-27:
`a33b13c54d7de5d014abcb4c2c68e19ddd49c4c49e53a92d8d2e1dc31261574c`.
This is source-inventory evidence, not a runtime query result.

IPv4-mapped client/target canonicalization stays separate from the registry's
reverse-name scope; no additional mapped IPv6 namespace is silently added.

Policy denial, operator exact rewrites, SafeSearch, list answers/suppressions
and the existing ANY guard keep their current precedence. Explicit operator
local authority wins: guards never shadow an exact or ancestor local zone;
more-specific local zones win through maintained Catalog selection. While the guard is enabled, ordinary
routes at or below a guarded origin are rejected deterministically; private
forwarding uses the dedicated configuration. An explicit disabled guard restores
ordinary routing, including deliberately retained legacy reverse routes.
Ancestor ordinary routes remain valid but cannot override active guards.

## Explicit configuration

`private_reverse` is an optional strict object:

- Omitted or `enabled: true` selects empty guarded zones by default.
- `enabled: false` explicitly restores ordinary root/route resolution. This
  permits upstream traffic and must not be described as privacy enforcement.
- `target` is a closed `empty`, `plain` or verified `encrypted` target. It has
  no return-to-default marker or fallback form.
- `zones` is a bounded map of exact registry origins to the same target forms.
  Unknown origins, duplicate case-folded origins and malformed/unsafe targets
  reject the whole candidate. Disabled settings are validated too.

Plain/encrypted groups reuse current literal-address, TLS, hostname, port,
count and self-loop validation. No HTTP DTO, host resolver discovery, router
change, controller write or implicit trust configuration is added.

## Maintained runtime path

The existing Catalog remains the sole longest-label selector. Empty zones use
maintained `InMemoryZoneHandler` SOA/NS records with zone-apex NS/MNAME,
`nobody.invalid.` RNAME and equal TTL/negative TTL 10800, following
[RFC 6303 section 3](https://www.rfc-editor.org/rfc/rfc6303.html#section-3).
There is no custom DNS parser, serializer, cache or resolver.

One global private forwarding pool/cache is shared across every origin that
selects it. Each explicit per-zone forwarding override consumes one additional
pool; an empty zone consumes none. Unused global targets consume no pool.
Actual root, route, fallback and private pools partition the same configured
cache budget exactly once and register with the same cache-clear handle.
Every pool inherits the maintained ordering/concurrency and TTL options.

A terminal scope adapter around a private forwarder checks its registered
origin and uses maintained reverse-name parsing before forwarding. Invalid
names fail locally. Errors, timeouts and trust failures never consult the
public root or another route. Every configured private target is checked
against every actual listener address, including mapped/ephemeral/encrypted
addresses, at startup and candidate reload.

Controller compilation preserves the entire local setting. Atomic reload
stages configuration/catalog/cache together; failures retain last-known-good
bytes and runtime. Durable restart keeps the chosen configuration even if an
external startup file changes. Existing in-flight snapshots may finish under
their old settings, as with other routing changes.

## Evidence gates

Require counted UDP/TCP proof of negative SOA and zero default/fallback egress
for representative registry families, positive public reverse controls,
explicit local forwarding and its failure isolation, disabled behavior,
ancestor-route and operator-authority precedence, denial/rewrite precedence,
invalid candidate retention, actual-bind loop rejection, managed pull and
durable restart. Unit checks must cover all registry origins, closed config,
omitted serialization, actual pool counts/budget/clear and inherited options.

A passing subset leaves UP-10 partial. DNS64 synthesis, forward special-use
names, address-latency selection and household/network cutover remain separate.

## Explicit legacy-route recovery

An older accepted bundle may contain an ordinary route at or below a guarded
origin. Guard-on startup rejects that conflict without mutating the bundle or
external config. This validation change is intentional and must be preflighted
before any guided network apply. Default/fallback targets are never silently
converted to private forwarders.

Recovery requires an explicit stopped-writer opt-out. A separate
check/apply tool (not an extension of the existing schema converter) uses
an expected source SHA256 and stopped-writer acknowledgement, retaining an
exact private no-clobber backup and validating the complete opt-out candidate
before atomic replacement. It sets only local
`private_reverse.enabled=false` and advances bundle/envelope generation once;
policy age/revision, filter generation/material and managed digests stay intact.
The source fence is a last reread, not atomic compare-and-swap against a live
writer. Stop all writers first. Already-disabled/no-conflict inputs do not
fabricate a recovery or advance counters; unrelated corruption is rejected.
The external startup config is never edited: operators must update it
separately so later reloads do not reintroduce the conflict. The exact CLI
contract is `vantyr-dns-private-reverse-recover (--check | --apply) STATE
--expected-sha256 HASH --stopped-writer` (flags/path after the mode may be reordered). Independent review found no recovery blocker. Guided network provisioning must preflight this conflict and
resolve it before apply; that orchestration is a separate required contract.

## Pinned loopback forwarding limitation

The maintained cached resolver synthesizes `localhost.` for loopback PTR names
before upstream lookup. A configured private target therefore cannot override
127 reverse PTR or the IPv6 loopback PTR through this public API. Default empty
zones still guard their exact registry origins locally. Explicit loopback
forwarding override remains unsupported; it is characterized separately with
zero selected-private and public-root egress, not bypassed through raw requests
or a replacement cache. Selected-pool/cache evidence uses ordinary guarded
192.168 reverse names. This limitation stays visible in acceptance status.

If the final source fence fails after a backup was created, the source is not
replaced and that private backup remains. Inspect/reconcile both files while
writers stay stopped; the tool never overwrites that backup on a later attempt.
Do not treat the failure as a completed recovery.

## Candidate validation

On 2026-11-27, the complete component command `cargo test --locked -p
vantyr-network-dns --tests` passed 426 tests with zero failures or ignored tests across
all 32 discovered targets. This includes 18 private-reverse real-wire tests and
11 explicit recovery tests, including negative cases and durable restart. Four
binary unit-test targets contain zero tests; CLI recovery behavior is exercised
by the recovery integration target.

After that run, three mechanical test-only borrow/dereference cleanups were
applied. Strict `cargo clippy --locked -p vantyr-network-dns --all-targets -- -D warnings`
passed on the resulting source. The complete tests were not rerun after those
nonsemantic cleanups. Independent review remains required before acceptance;
the loopback forwarding limitation above remains open.

## Alias-following review blocker and correction

Independent review found that Catalog selection alone is insufficient: the
maintained caching resolver follows a public PTR CNAME internally on the
selected public pool. A target under a guarded reverse origin therefore did
not revisit Catalog and could leave through a root, route or fallback resolver.
The earlier 426-test run did not cover that path and does not establish the
complete egress contract.

The correction uses the maintained public `ConnectionProvider` customization
seam and wraps the returned `DnsHandle`. Every typed request is checked before
calling the underlying handle, including queries created during alias following.
Public pools refuse protected reverse names while the guard is active. Private
pools permit only their selected origins. Refusal is a semantic DNS error,
outside the transport-only fallback allowlist. An explicitly disabled guard
restores unrestricted ordinary forwarding.

The wrapper delegates connection creation, TLS verification, exchange handling,
EDNS, response caching and alias resolution to the same pinned library. It adds
no parser, transport, resolver or cache engine. Aliases across this namespace
boundary fail closed; they are not rerouted into a private pool or Catalog.
Direct configured private and operator-authoritative routing keeps its existing
precedence. Inline records already returned by a public peer are not a new
outbound query; this boundary is about outbound namespace isolation.

The pinned public API/source review confirms the connection seam sees every
internally followed query. A semantic REFUSED is terminal within one pool
attempt and never matches the application's unreachable-only fallback. The
library RetryDnsHandle may repeat the same local refusal within its existing
retry bound; each repeat is denied before the underlying send. This intentionally
avoids fabricating authoritative NXDOMAIN/SOA data for an alias target.

The new counted regressions cover root, ancestor route, non-activation of
fallback, an actually selected fallback, multi-hop aliases, cache-enabled
repeats, disabled follow/answer control and direct selected-private control.
Repeated failed lookups do not claim a demonstrated warm-cache hit. Cache hits,
hosts and special-use synthesis above this seam do not create network sends;
each resolver retains its own maintained cache and immutable scope. A private
pool escape case also checks that a private chain cannot leave its origins.
The affected command on 2026-11-27 passed 233 tests across all eight requested
targets: library 122, cache 14, encrypted upstream 17, private reverse 18,
CNAME regressions 10, explicit recovery 11, SafeSearch 27 and routing 14. Zero
failures or ignored tests; all requested targets ran. Strict all-target clippy
passed on the same unchanged Rust source. The other targets from the earlier
426-test run were not rerun for this correction. Fresh independent GPT review
of `33b569e2` found no blockers and closed the P1 based on source plus the
supplied runtime evidence. The ten new regressions comprise nine counted
network tests and one static check. DNAME/referral variants have no dedicated
new regression, although any generated outbound question crosses the same
checked boundary. No independent runtime rerun by the reviewer or complete
DNS acceptance is claimed.
