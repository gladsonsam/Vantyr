# Managed device-profile publication contract

Status: bounded publication and worker-selection contract accepted locally in
`8e217025` (source `68071531`). Frontend wiring may use the existing policy
routes and transitions below. Saved publication is distinct from worker delivery
or application; dynamic proxy policy delivery and the remaining workflows are
not accepted by this contract.

The existing household policy publish route accepts the optional member
`device_profile_assignments`. A present object has exactly two required fields:
`by_device` maps device UUID strings to profile names; `fallback_profile` names
an existing deny-only profile. There is no hardcoded fallback profile name.
The shared Policy field is appended and omitted when None, preserving previous
canonical bytes and schema 1. Every worker must persist the matching typed field
in its strict Config and preserve whole-policy reconstruction equality.

Example additional draft member:

```json
{
  "device_profile_assignments": {
    "by_device": {"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee": "school"},
    "fallback_profile": "limited"
  },
  "expected_revision": 12
}
```

The ordinary whole-policy fields remain required. Profile definitions and the
assignment map are published together as one policy revision. None retains
local profile selection; Some uses only the shared evaluator's device layer.
Missing mappings use the declared managed fallback, including unknown DNS
sources. Selection neither creates a person identity nor proves adulthood.

## Closed write transitions

| Current head | Draft member | Intended result |
|---|---|---|
| None | Missing or null | Keep legacy None semantics and canonical omission |
| None | Valid object | Enable managed selection; require expected revision when a head exists |
| Some | Missing or null | 409 conflict, no writes or revision advancement |
| Some | Valid object | Replace managed content with matching expected revision |
| Some | Object with empty by_device | Explicitly unassign all devices; managed fallback remains active |
| Some | Disable / return to None | Unsupported; no implicit disable operation |

Explicit managed disable and rollback to legacy None remain required subsequent
workflows, with their own affirmative authorization and recovery contracts; the
initial batch does not implement them. Rollback from managed Some to a legacy None revision is refused. A rollback to
managed Some revalidates every profile and device inventory reference; historical
content is never silently repaired. Desired-policy selection must also revalidate
historical inventory before pinning it, and cannot select a legacy None revision
while the current head is managed. Missing and null intentionally have the
same rejection behavior when the head is managed; no double-Option decoding is
needed to authorize an implicit downgrade.

## Validation and storage

The household-wide map may include devices outside any one worker's local
configured subset. Only a recognized local Device.id selects a binding; extra
entries create no local source mapping, device, person or assurance. All unused
entries still undergo profile-reference validation. The map is capped at 256 non-nil device UUIDs. Profile IDs use the existing bounded
ASCII profile-name contract (64 bytes); each mapped name and the required fallback
must exist in the proposed profile definitions. The household default remains
Deny, and the fallback contains no Allow rules. Existing 32-profile, rule, string
and 64 KiB canonical-body bounds still apply. Invalid references reject the whole
candidate even when an unrelated higher-precedence rule might allow a request.

The existing network_admin, CSRF, household lock, monotonic revision, expected
revision CAS and audit routes remain in force. Inventory references are checked
inside the locked transaction. No new table or migration is needed: assignment
content lives in the existing revisioned canonical policy JSON.

Device deletion validates every current/desired-pinned stored policy through
the same typed, canonical-byte, metadata and digest checks before inspecting
assignment keys. A damaged body or stale checksum rejects deletion without
repair or writes. It must refuse a device referenced by the current head or any
desired pinned policy. Operators explicitly publish unassignment and advance old
desired pins first. Unpinned history may retain the old UUID, but re-selection or
rollback must fail inventory validation after deletion. No cascade, policy rewrite
or silent fallback is part of deletion.

## Worker behavior and higher precedence

The managed fallback is a restrictive device-layer default, not a ceiling over
explicitly authorized higher layers. Stale fail-closed and baseline deny remain
final; valid scoped exceptions and verified-person rules keep their existing
precedence. Asserted, expired, revoked or mismatched identity cannot become a
verified child through profile assignment. Both evaluate and HTTP inspection
preflight must use the same shared selector. Under Some only obsolete local
profile-membership checks are bypassed; all device UUID, transport, name, byte
and collection validation remains required.

The DNS carry work includes typed HTTP matchers, person rules and exceptions
without interpreting URL paths or inventing a second evaluator. Existing server
publication guards for those fields remain until their separate authenticated
scope/expiry/revocation/inventory contracts are fully supported and reviewed.
Those final management features remain required, not accepted or excluded here.

## Compatibility evidence and pending gates

The separate exact old DNS source at 4f7ce48b passed two compatibility tests:
live TLS new-field digest refusal, durable Config carry refusal, and positive
legacy controls. The same proof characterized Policy-only durable carry as
unsafe acceptance. New writers must therefore always persist lossless Config
carry for Some; Policy-only storage is forbidden. The corrected three-crate full test gate passed 512 tests across all 36 targets:
DNS 455, shared policy 33 and runtime 24. This includes real TLS full-carry
delivery, managed local reload, durable restart, already-stale restart and
identity isolation. Strict all-target lint for those three crates passed.
Consumer/server all-target compilation and strict lint passed. The full proxy
runtime suite passed 165 tests across all eight targets, including seven managed
configuration tests and the existing forwarding, inspection and identity suites.

Disposable PostgreSQL 16 HTTP evidence comprises 18 passing policy/mutation
cases from the full 20-case run plus two passing affected corruption cases after
a test-only fixture correction. This is not a single fresh 20-case rerun. Both
corruption cases exercise removed/null assignment fields and removed by_device,
with immutable trigger presence/enabled state checked before injection and
restored before HTTP. Deletion returns 409 and preserves device, policy bytes,
checksum, revision and audit state. The initial stale-codegen failure and the
subsequent immutable-trigger fixture failures remain distinct failed evidence.

An actual old proxy binary built from exact source 4f7ce48b, with its locked
dependencies and fresh policy/PKI/proxy compilation, passed three bounded
check-config checks: empty-rule legacy None accepted; paired nonempty Some and
empty Some both rejected for the unknown assignment field. Fixture and ELF hashes
and private modes remained unchanged. Network syscall traces showed zero
socket/bind/connect/listen/accept/send/receive calls; only internal Unix socketpair
creation occurred. These are three CLI compatibility checks, not Rust tests or
proof of dynamic proxy policy delivery. Shared build targets require local
entrypoint timestamp refresh when switching checkouts to avoid mtime-based reuse.

These results support this bounded implementation chunk. Explicit managed
disable, rollback to legacy None, full dynamic proxy policy delivery and full
authenticated person/exception/HTTP publication remain required subsequent work.
No complete assignment workflow or overall backend completion is claimed.
