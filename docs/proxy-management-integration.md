# Proxy authority and worker integration

Exact authentication origin is now enforced on the server in `db921673`.
Enrollment grant issue/consume requires the exact live dashboard OIDC cookie;
local, unknown and historical null origins cannot be promoted by a label or
account link. Grants and verified sessions pin that existing dashboard session
ID and cannot outlive it. Proxy issuance resolves current person authority;
evidence requires the matching originating cookie. Sync and introspection
recheck that pinned origin, and later login cannot revive old credentials.
Administrative dashboard access remains distinct from person sign-in proof.

The bounded integration passed 63 disposable PostgreSQL cases (29 enrollment,
11 origin, 23 proxy compatibility), strict all-target server Clippy and fresh
source reviews. Earlier actual callback, local-password and upgrade evidence
remains separate. These checks establish server authority decisions, not
immediate offline worker revocation, client renewal, installed trust or complete
traffic coverage. Worker reporting composition remains unaccepted after its
separate provider-stopped test run; see the continuation checkpoint.

Reviewed proxy authority and worker delivery are accepted locally in `1acec429`.
The assembled backend passed 28 proxy tests (including the populated DNS-event
credential upgrade), 15 DNS-event tests and 23 gateway tests, plus strict server
lint. The isolated worker passed all 99 tests and strict all-target lint;
independent source reviews found no blockers. No household routing, trust installation,
frontend delivery or coverage verification is claimed.

The account and policy-authority integration now preserves historical publisher
UUIDs while requiring a live publisher for every new revision. Account creation,
role changes and deletion use the coordinated transaction protocol; deleting the
last live household network administrator is rejected until another exists.
Policy history remains inspectable after its live authority expires or is
revoked; worker delivery requires current exact-origin/approval authority.
The assembled projection passed compilation and 193 unique selected cases across
a 192-pass run with one setup timeout plus a separate affected-case pass.
Protected publication and approval/revoke/detach/managed-disable routes now have
a separate accepted [authoring contract](network-policy-authoring-api.md). Fresh
assembled validation passed 215 selected cases in one run after security review
and strict nested-input correction. Saved revisions still require explicit
gateway pins. These results do not establish dynamic worker application or
installed device trust.

## Current API

All household routes below have prefix
`/api/network/households/{hid}/proxy`. Mutations use the existing dashboard
session and CSRF middleware. Household locks serialize mutations; this is a
credential/session lifecycle, not a desired-config CAS or policy acknowledgement.

| Route | Methods | Required household grant |
|---|---|---|
| `/credentials` | GET, POST | `network_admin` |
| `/credentials/{cid}` | DELETE | `network_admin` |
| `/credentials/revoke-all` | POST | `network_admin` |
| `/sessions` | GET | `network_admin` |
| `/sessions/{sid}` | DELETE | `network_admin` |
| `/access` | GET | `network_admin` |
| `/evidence` | POST | `network_enroll`, exact current originating identity/binding |

Request DTOs live in `server/src/network/proxy_dto.rs`. Credential issuance takes
`person_id`, optional `device_id`, `label`, `expires_in_hours` and optional
allowlisted `scopes`; evidence takes only `credential_id` and `command`. Evidence
person identity is derived from current verified server state, never a header,
IP or label. Credential secrets are returned once and stored only as hashes.

Cookie-free worker POST routes are
`/worker/network/proxy/credentials/sync` and
`/worker/network/proxy/evidence/introspect`. They require a current
household/gateway-bound proxy worker Bearer with explicit `introspect_proxy`
scope. Request bodies are bounded to 16 KiB. Gateway, client proxy, enrollment
and session-evidence credentials are separate authority families.

## Runtime and security boundaries

- Production authority URLs require HTTPS with normal chain/name verification.
  Explicit literal-loopback HTTP constructors are test seams; the production
  binary supplies no environment bypass. Test trust roots/dial pins are compiled
  only in tests. Ambient TLS key logging is not enabled.
- The maintained pooled async client has no ambient proxy, a whole-exchange
  deadline, streaming response cap and no queued admission. Sync and evidence
  clients each allow at most 16 concurrent calls: 32 combined.
- Credentials and assignments publish atomically. Requests recheck snapshot
  generation after evidence verification. Expired/stale/unreachable authority
  fails closed; server-backed mode never falls back to bootstrap credentials.
- Server issuance, synchronization and evidence consumption check current
  originating sign-in, binding, enrollment generation, assignment, device,
  credential and command scope. Sign-out, remap or revocation cannot revive a
  receipt. Consumption is atomic and single-use.
- Supplied malformed, duplicate or unverifiable evidence denies rather than
  becoming absence. Evidence can be consumed before a later worker/policy/TLS
  denial; there is no unsafe give-back or retry on a replacement snapshot.
- Server-issued credentials currently require personal devices. Worker support
  for shared-device semantics does not imply server issuance support.
- Revocation affects new requests after synchronization. Established opaque
  CONNECT tunnels are not retroactively terminated; they end through normal
  close, idle timeout, restart or separate operator action.

Worker credential denial is 407; invalid evidence is 403. Worker control-plane
authorization failure is 401; an excessive live credential cohort fails the
whole synchronization with 503. Access/status responses retain
`network_coverage: unverified`.

## Migration boundary

Migration 0083 is newly introduced on this backend branch. Before its first
accepted publication, its gateway command constraint was corrected to preserve
`report_dns_events` alongside `introspect_proxy`; existing credential rows gain
no scopes. All previously tracked migrations remain byte-identical.

Migration 0087 adds immutable nullable origin references without identity
backfill. Old NULL-linked proxy rows fail closed and require explicit revocation
and reissuance. The upgrade regression proves SQLx applies missing lower migration
0083 after an existing 0084-0086 installation while preserving an existing
DNS-event credential row and its scopes exactly. Do not edit an applied migration.

## Validation limits

One assembled E2E run observed two echo-origin hits instead of one after the
correct CONNECT payload/reply. Source inspection showed one pinned dial; a
focused rerun and the final combined 28-test run passed with the assertion intact.
The cause of that earlier observation remains unconfirmed. The test retains a
bounded received-length diagnostic; no assertion was weakened. These are focused
acceptance gates, not a single full-workspace pass or independent coverage proof.

No automatic routing, CA trust, device onboarding, HTTP/2, WebSocket, frontend or
household-cutover acceptance follows from this backend contract.
