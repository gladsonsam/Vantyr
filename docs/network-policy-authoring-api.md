# Household policy authoring and temporary approvals

Status: accepted locally after independent security/integration review,
assembled server compilation and 215 selected root tests (60 pure, 155 SQLx).
No deployment, browser rendering, dynamic worker application or installed trust
is established by those checks. All responses describe saved proposals.

## Authorization and transport

Management routes use the `/api/network/households/{hid}` prefix, the real
dashboard cookie and the existing CSRF middleware for mutations. They require
that household's `network_admin` grant; a platform role alone is insufficient.
Permanent person/path policy management does not establish a verified person.
Temporary approval creation additionally requires `network_enroll` and the
actor's exact current OIDC cookie, live binding generation, personal-device
enrollment and active assignment. Local/unknown sign-in origins cannot approve.
Revoke/detach are administrator removal intents.

`origin_session_id` is the UUID of a current `network_verified_sessions` row
(the enrollment session response's `id`), not a dashboard cookie/session ID.
It must belong to this actor and pin this exact current dashboard sign-in;
a later login or another same-user session cannot substitute for it.

## Routes and bodies

All bodies are closed: unknown fields, including nested fields, are rejected.
UUIDs below are actual household inventory/session/ledger coordinates.

| Method and suffix | Body | Result |
|---|---|---|
| POST `/policies` | Existing `PolicyDraft`, with protected-layer presence/CAS rules below | `revision`, `body_sha256`, `status: "saved"` |
| POST `/policies/approvals` | `origin_session_id`, `scope`, `rules`, `duration_secs`, `expected_revision` | `approval_id`, `revision`, `body_sha256`, `status`, `policy_changed`, `ledger_changed` |
| POST `/policies/approvals/{approval_id}/revoke` | `expected_revision` | Same approval-change shape; repeated no-op preserves revision and first revocation metadata |
| POST `/policies/approvals/detach` | `expected_revision`, `approval_ids` | `revision`, `body_sha256`, `status`, `detached_ids`, `policy_changed` |
| POST `/policies/disable-device-profiles` | `expected_revision`, `source_revision`, `intent: "disable_managed_device_profile_selection"` | Saved revision/digest/status plus `source_revision`, `operation`, `changed_fields`, `gateways_still_pinned_to_managed` |
| POST `/policies/rollback` | `source_revision`, optional `expected_revision` subject to protected CAS | Saved revision/digest/status |
| PUT `/gateways/{gid}/desired-policy` | `revision` | Existing explicit desired assignment contract |

Approval scope uses the shared externally tagged representation:
`{"device":"UUID"}`, `{"person":"UUID"}`, or
`{"device_action":{"device_id":"UUID","action":"http"}}`.
Supported action values remain the shared enum; normal policy/subject validation
still applies. Scope labels or UUIDs alone never prove current identity.

Duration is 1..86400 seconds, capped by the exact origin's remaining lifetime.
Approval rules contain 1..128 entries; each policy has at most 64 approval
references. At most 256 not-hard-expired ledger entries occupy a household,
including revoked entries. The server generates approval UUID, approver,
publication/approval times, expiry and immutable canonical payload/digest.
Detach accepts 1..64 unique non-nil named approval IDs and only removes unusable
(expired, revoked or otherwise unavailable) references. A usable reference
requires revocation, rather than a detach bypass.

## Complete draft and lossless editing

`PolicyDraft` fields are `baseline`, `device_profiles`, optional `person_rules`,
optional `exceptions`, `default_effect`, `timezone`, `stale_after_secs`,
`event_retention_secs`, optional `expected_revision` and optional
`device_profile_assignments`. Household/revision/publication time are not
caller fields. The default effect remains deny and the existing deny-only
baseline, inventory, rule/profile, IANA timezone and size limits still apply.
The raw management cap is 128 KiB; canonical stored Policy is capped at 64 KiB.

Missing protected fields differ from explicit empty collections. Present
`person_rules: null` or `exceptions: null` is a 400. Once the head contains
person rules, omission is a 409; explicit `{}` with current CAS clears them.
When exceptions exist, generic publication must carry their exact current
ordered immutable vector. Minting, editing, removing, reordering or substituting
that vector is a 409; use the dedicated operations. Explicit `[]` is allowed
when the current vector is empty. Fetch and preserve the complete current Policy
when editing unrelated settings; do not rebuild or normalize approval metadata.

Protected current or candidate content requires current `expected_revision`
when a head exists. Missing/stale CAS is a 409; malformed/out-of-range values
are 400. The unprotected legacy token-optional contract is unchanged.
Duplicate dynamic map keys and UUID spelling aliases are rejected.

Nested Rule allows only `id`, `effect`, `matcher`, `schedule`, `reason`.
Schedule allows only `weekdays`, `start_minute`, `end_minute`, `timezone`.
HTTP path matcher objects allow only `host`, `path`; an unsupported `method`
member causes 400 rather than being discarded. Shared domain/host/category and
`any` representations remain. Exception carry permits only `id`, `approver`,
`approved_at`, `scope`, `rules`, `expires_at`, `revoked_at`; nested scope and
rules are strict too. Device assignments allow only `by_device`,
`fallback_profile`, with duplicate typed device IDs rejected.

A managed assignment cannot be silently downgraded by omission/null. Disabling
from the current head clears only its assignment map and preserves other layers.
Disabling from history requires an already unmanaged source and restores its
complete content. Historical rollback/disable revalidate inventory and live
approvals and cannot silently drop current exception references. Use explicit
revoke/detach first. History bodies, original publisher and timestamps remain
immutable and structurally inspectable after live authority expires.

## Saved, desired and delivered

Publish/approve/revoke/detach/rollback/disable never advance gateway pins.
The caller must separately set desired revision for each gateway. Responses with
`status: "saved"` mean neither applied nor enforced. Disabling can leave older
managed revisions pinned; expose `gateways_still_pinned_to_managed` truthfully.

Authenticated worker retrieval validates current credentials, exact origins,
ledger and inventory before returning the complete stored Policy, original
publication time and content digest. Expired/revoked/unavailable approval pins
are refused; regrant or a new sign-in does not revive them. Dashboard historical
inspection remains distinct from live delivery. DNS/ProxyConfig equality proves
configuration carry, not dynamic enforcement, traffic coverage or OS trust.

Malformed bodies/unknown nested fields are 400, missing authority is 403,
missing household-scoped approval is 404, and stale CAS, unavailable approval,
invalid transition or occupied capacity is 409. Do not treat an error as a save,
advance local revision/pins, or claim worker success.

Implementation: `policy_dto.rs`, `policy_http_input.rs`,
`policy_approvals_dto.rs`, `policy_service.rs`, `policy_approvals_service.rs`.
The legacy pure builder remains closed to protected layers; the mounted service
uses its structural authorized builder only after locked authority validation.
The test OIDC constructor is separate from the earlier real callback tests.

## Actual-module HTTP validation

The assembled backend fixture exercises actual frontend endpoint/builder modules
against real cookie/CSRF routes in four phases (42/11/2/7 assertions), including
ordered exception carry, exact origin refusal, repeated revoke with full-ledger
preservation, unavailable batch detach, immutable history, explicit gateway pins
and real approval expiry. Separate Rust worker requests establish live policy
retrieval refusal without credential-usage mutation. Six cleanup ownership cases
and the four-phase scenario passed separately; exact evidence and limitations are
in the continuation checkpoint. These are HTTP/module results, not browser UI,
callback cryptography, dynamic enforcement or installed device-trust acceptance.
