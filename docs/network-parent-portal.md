# Parent setup and family portal


## Active end-to-end goal — 2026-11-29

The target is one family onboarding experience: join the selected Wi-Fi with a
personal account, open its automatic setup page, continue through the supported
phone trust/connection approvals, then verify browser protection and the person's
actual device binding. Current deployment does not yet establish this full flow.
Use maintained identity, EAP/RADIUS, TLS and connection engines. Do not implement
a password directory, EAP stack or native connection app inside Vantyr.

The goal includes enterprise Wi-Fi account authentication, not only the current
shared-password SSID and OIDC web portal. Authentik's documented password RADIUS
path is PAP; PEAP/MSCHAP must not be offered as compatible. Establish a maintained
TLS-tunnel/EAP adapter and exact verified issuer/subject mapping before enabling
personal Wi-Fi login. A RADIUS login or MAC observation alone is not an OIDC
person grant or permission to issue an inspection credential. Preserve explicit
family approval and secure enrollment binding. Initial trust may require a
bootstrap connection before a phone can join enterprise Wi-Fi; detect that
platform requirement instead of promising an impossible first-join sequence.

### Account-server authorization seam

Authentik supports an OAuth access token with `goauthentik.io/api` for API calls
on behalf of its authorizing user. Its outposts receive platform-generated
service accounts and tokens. A supported setup can therefore use a separate,
parent-session-bound authorization-code/PKCE step, review the exact provider and
outpost effects, then keep only the scoped outpost identity needed at runtime.
Do not add API administration scope to ordinary family sign-in, expose tokens
in URLs/browser state, or treat an OAuth scope request as proof that the current
provider grants it. Existing provider mappings, user permissions, runtime token
scope and expiry must be discovered/verified. This setup seam is not implemented
or configured by the current authentication-component tests.

References: [Authentik API authentication](https://api.goauthentik.io/authentication/),
[OAuth provider scopes](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/),
[outpost service identities](https://docs.goauthentik.io/add-secure-apps/outposts).

### Completion criteria

1. Fresh Compose install: parent creates the admin account, connects the identity
   provider and UniFi, selects or creates a network and Wi-Fi, and reviews exact
   effects. No home-specific IP, VLAN, rule ID or provider hostname is a default.
2. Discovery checks supported controller namespaces and capabilities, including
   modern zone-based policies even when the legacy rule collection is empty.
   Unknown match shapes, pagination, permissions and versions remain unknown;
   they must not be treated as an empty firewall or proof of reachability.
3. Reachability planning distinguishes server-local probes from selected-client
   network evidence. Check DHCP and subnet/VLAN path, UDP/TCP DNS, app/provider
   DNS including IPv6, welcome HTTP, verified HTTPS and proxy transport. Review
   exact service endpoints and ports; preserve DNS policy and TLS validation.
4. On flat/already-working networks, do not create unnecessary rules or networks.
   When isolation blocks required services, prepare minimum network-to-service
   exceptions before the actual matching deny. Preserve unrelated rules and
   their relative order. Rule creation ACK/index is not ordering verification.
5. Apply uses current parent authority, scoped approval, exact snapshots/CAS,
   readback and honest uncertain-write handling. Retrying does not duplicate
   networks, rules, credentials or grants. Recovery removes/restores only owned
   effects and refuses to overwrite intervening changes.
6. Automatic sign-in page hands off to the system browser when needed and resumes
   setup. Network authentication, family sign-in, device enrollment, OS trust,
   connection import and actual inspected browser traffic remain separate checks
   behind a concise progress UI. Connected requires relevant verified evidence.
7. Actual Android acceptance demonstrates personal Wi-Fi login, the portal,
   certificate/maintained app approvals, real URL/device/person activity, browser
   allow/block enforcement, renewal, reconnect and removal. Automated fixtures
   do not substitute for these phone observations. Unsupported applications and
   phone restrictions remain visible without claiming universal inspection.

### Required automated scenarios

- Flat subnet and routed VLAN without blocking rules: no unnecessary adaptation.
- Existing isolation with an old/other DNS exception: exact new DNS/sign-in/proxy
  paths detected, bounded exceptions proposed, no widening of the old exception.
- Modern policies present with an empty legacy API; legacy-only and unsupported
  controllers; authenticated transport errors, limits and malformed matches.
- Rule precedence, address/network groups, disabled rules, opposite selectors,
  established return traffic and IPv4/IPv6 differences. Unsupported selectors
  cannot be guessed to allow a service or bypass an explicit parent restriction.
- Required exception already exists; repeated preview/apply, partial write or
  lost ACK, stale snapshot, reordered rule set, rollback with operator edits.
- Client DNS differs from the server resolver; local portal/provider addresses
  versus public AAAA/A answers; prelogin access and both independent UniFi fields
  redirect_https (interception) and redirect_to_https (portal redirection).
- Real maintained TLS transport fixtures for discovery/apply/readback; owned
  network/HTTP integration for prelogin, authorization, enrollment and failure
  recovery; actual client-network DNS/HTTP checks where a test boundary permits.

No assertion of support for every router/network topology: define supported
capabilities, verify the chosen path and provide a specific actionable fallback.
No additional nested agent tree; keep implementation and checks in coherent batches.


Latest user direction, 2026-11-29. Required work in the active full home-network
goal. Full portal/router/phone acceptance is incomplete; the source boundary
below does not establish a deployed or working captive portal.

The parent connects UniFi once, chooses an existing network and Wi-Fi or creates
a new family network/Wi-Fi, reviews the actual changes, then approves. Vantyr
manages DNS, filtering, service connections and renewal. Each family member has
one human account; technical worker/device credentials stay internal. Never copy
the router administrator's password into family accounts or distribute it to
phones. Reuse actual account authentication and parent-confirmed assignments;
a hostname, MAC, portal URL or controller observation is not person proof.

Authentik or another supported OpenID Connect provider owns family credentials.
Reuse its sign-in and signed identity/group claims. Vantyr stores scoped family
permissions and parent-confirmed person/device links; it must not create a second
family password directory or copy provider passwords. Identify members by the
verified issuer and subject, never by matching email, display name or hostname.
Family portal sign-in needs its own limited session and server-bound login
purpose: ordinary dashboard account auto-provisioning is not a portal access
grant. Keep the parent administration login and local recovery separate.

The same identity provider may also serve Wi-Fi through a compatible maintained
RADIUS service. This is a capability check, not a promise that OIDC passwords
work with every EAP method. Authentik documents PAP and EAP-TLS support; do not
present password-based PEAP/MSCHAP as supported without an actual compatible
provider path. The parent should configure the identity connection once; Vantyr
should guide the supported sign-in and device enrollment steps.

The device entry point is the Vantyr portal after joining Wi-Fi. Sign in, review
what web protection can see, approve the appropriate OS certificate/connection
steps, then verify. Reuse the maintained sing-box client and existing private
setup/profile/certificate/renewal/removal APIs. No custom native connection app,
separate gateway/token screens or claimed silent certificate installation.
Open the system browser when a restricted captive-portal browser cannot complete
installation. Keep the manual private-link path for recovery and non-portal
networks, without presenting it as the normal first-run experience.

Wi-Fi authentication and TLS inspection are distinct trust relationships.
Enterprise Wi-Fi authenticates before IP access or the portal is available;
its EAP server-certificate prompt does not approve inspection trust. A website
cannot install an inspection root or approve a VPN on the user's behalf.
Use one guided enrollment experience with honest platform-specific approvals.
One family identity does not require reusing the same raw password for every
technical protocol: service/device secrets can be scoped and renewed internally.
If username/password Wi-Fi is offered, use a maintained RADIUS/EAP engine and
current account verification; do not implement EAP/crypto or introduce another
parent-facing account directory. Exact supported router and mobile paths still
need capability and real-device evidence.

UniFi's documented external-hotspot flow redirects a preauthorized guest to an
external portal. After real authentication, its API can authorize a client and
read back authorization state. Redirect MAC/SSID/return-URL parameters are
untrusted hints: resolve against the selected current controller/site/network,
require an actual pending guest association, bind a short-lived server-held
continuation to that association and family/device enrollment, and constrain
return URLs. Never accept a browser-supplied client identity as authorization or
permit cross-home, cross-site, replayed or expired authorizations.

Network/Wi-Fi creation and existing-network updates require bounded typed plans,
current capability checks, exact preview, explicit approval, CAS/read-back and
guarded recovery. Preserve unrelated settings/PSKs, redact secrets, and never
restore an old whole-controller document. Recovery of newly created resources
may remove only the exact owned resources after checking for intervening edits.
Existing networks must not be silently converted to guest/Hotspot zones or have
client isolation weakened. Preauthorization access must be narrowly sufficient
for verified portal, certificate/profile delivery and the maintained app path.
Account revocation and device removal must terminate the corresponding access
without granting another command or claiming installed trust was removed.

Acceptance remains incomplete until a fresh Compose install, real parent and
family login, selected existing/new network and Wi-Fi preview, approved apply,
actual guest redirect, both supported phone approvals, real DNS/HTTPS activity,
renewal, removal and conflict-aware recovery are verified. A green DNS probe or
saved controller config alone does not satisfy this flow.

Primary contracts checked on 2026-11-29:
- [UniFi Hotspots and Captive Portals](https://help.ui.com/hc/en-us/articles/115000166827-UniFi-Hotspots-and-Captive-Portals)
- [UniFi External Hotspot API](https://help.ui.com/hc/en-us/articles/31228198640023-External-Hotspot-API-for-Authorization-Clients)
- [UniFi RADIUS configuration](https://help.ui.com/hc/en-us/articles/360015268353-Configuring-a-RADIUS-Server-in-UniFi)
- [Apple manual certificate trust](https://support.apple.com/en-ie/102390)

Identity provider contracts checked on 2026-11-29:
- [Authentik OpenID Connect](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/)
- [Authentik RADIUS](https://docs.goauthentik.io/add-secure-apps/providers/radius/)

Current implementation boundary (2026-11-29):
- Additive migration0106 stores provider issuer/subject members, bounded one-use
  PKCE continuations and hash-only family sessions. It stores no passwords or
  provider tokens and grants no dashboard/network permissions. Applied live with
  the family candidate app; family sign-in remains OFF pending provider callback
  confirmation and parent enablement. The schema106-compatible recovery app is
  prepared and tested; the prior105 binary is not a rollback after migration.
- Parent-only `/api/network/households/{hid}/family` configures sign-in and lists
  pending members; `/family/members/{mid}` confirms a person or revokes access.
  Writes use the exact fresh parent session/CSRF/Home grant and revision checks.
- Public `/api/family/{hid}/login` and `/api/family/callback` use the configured
  OIDC client, distinct registered callback, server-held state/nonce/PKCE and a
  browser-bound short-lived continuation. Home and provider configuration are
  pinned server-side. Portal sessions are not dashboard cookies. Provider groups
  are not automatically translated into family permissions or dashboard roles.
- `/api/family/me` reads only that session's membership; `/api/family/logout`
  requires its independent CSRF and exact public origin. Verified HTTPS through
  the trusted terminator is required, response caching is disabled and sessions
  are bounded to four per member/eight hours. Limits:128members/32pending logins
  per Home; expired entries are reclaimed in the same Home transaction.
- The small public `/family` page bypasses dashboard/agent providers; People &
  devices has parent approval and a shared sign-in link. Pending approval refreshes
  automatically and the first approval keeps that exact verified sign-in. A changed
  person link or revocation closes its old sessions and family-issued credentials.
- `/api/family/devices` lists only active parent-confirmed personal phone/tablet
  assignments (owner/member/managed). `/devices/{device}/setup` requires the exact
  family cookie, its CSRF, the public origin and explicit `replace_existing`.
  It reuses the existing private phone handoff, signer, sing-box profile and
  credential engine. No synthetic dashboard administrator or person proof.
- Additive0106 now also pins family-issued device rows to the member revision and
  exact assignment. One shared assignment view governs listing/admission and a
  device-authority view governs renewal/profile access and worker refresh. Parent
  issued capabilities stay independent. Revocation cannot revive a prior secret;
  deleting the exact assignment cascades only its linked family-issued row.
- The family path requires the saved Home Wi-Fi and refuses a concurrent downgrade
  to manual mode. Parent-run legacy recovery stays distinct. Signing out of the
  portal or disabling new sign-in does not remove installed device protection;
  removing family access or the assignment closes its family-issued capability.
  Removing just a setup revokes that credential; a still-approved member can enroll
  an assigned phone again. Device labels/assignment are not hardware attestation.
- This does not yet create or authorize a UniFi guest, approve OS trust, or establish
  RADIUS support. Real provider registration, phone OS approval and portal/network
  provisioning remain required before the full flow can be accepted.
- Provider administrator must register the exact family callback displayed in
  advanced provider setup. Existing dashboard callback registration alone is not
  evidence that a second redirect URI is allowed. No IdP settings were changed.

Guest-controller adapter boundary (2026-11-29):
- `network-unifi::guest` adds fixed official client-detail and guest-action paths
  to the existing verified HTTP/API-key adapter. Private, non-deserializable
  observations pin controller base, selected site, client ID, normalized MAC,
  controller connected-at timestamp and uplink. Fresh reads reject stale access
  state or reassociation before a single action. No arbitrary URL/body/retry.
- Explicit1–1440-minute pending-guest authorization and guest revocation use the
  documented actions, then read back the same association. An ambiguous response,
  read-back failure or intervening change returns Uncertain, never automatic
  retry or a connectivity/trust claim. Non-guest/wired/unknown shapes reject.
- Owned real-TLS checks pass both authorization/revocation and reassociation/
  no-retry contracts, including scope/duration checks before I/O and refusing a
  snapshot from a different controller authority. Evidence
  `/var/tmp/vantyr-unifi-guest-gate2/`;2passed,9unrelated cases filtered, no live
  controller, router mutation, server/image deployment or secret added.
- This is not wired to a public portal route. The application must first bind a
  genuine pending association to the selected current site/network/Wi-Fi and
  exact authenticated family continuation; redirect parameters are not authority.
  The official client detail does not supply Wi-Fi/network linkage, so it cannot
  replace that required association evidence. The existing session/password
  connection does not automatically gain API-key guest access. Historical
  read-only discovery saw401 on integration endpoints with session cookies;
  no present support or credential upgrade is inferred from those old results.
- Remaining work is the reviewed existing/new network and Wi-Fi plan/apply/
  recovery flow, portal/site configuration and association binding, current family
  authority on authorization/revocation, and actual portal/phone acceptance.

Normal-login guest adapter (2026-11-29):
- SessionClient now has a separate private typed SessionGuest read/action path,
  using its existing verified login/cookies/CSRF. The session controller protocol
  uses fixed `cmd/stamgr` authorize-guest/unauthorize-guest commands, confirmed
  against the maintained unifly-api session client. No general command endpoint
  or additional dependency was introduced.
- Exact selected network and Wi-Fi linkage, current internal site/client/MAC/AP/
  latest association and explicit guest/authorization booleans are checked before
  one action and read-back. Unknown authorization is not pending. Current fresh
  read-only inspection found zero guests, so real guest behavior remains unproved.
- Actual site portal settings are readable; existing auth mode is none, not the
  Vantyr external portal. No settings have changed. Server-held family authority,
  visitor association proof and reviewed portal/network/Wi-Fi provisioning are
  still required before exposing or accepting the complete sign-in flow.

Reviewed existing-Wi-Fi portal adapter (2026-11-29):
- `session_portal` builds a five-minute trusted SetupPlan from fresh selected
  network/Wi-Fi and site guest-access reads. Only WLAN `is_guest` and the shared
  site `portal_enabled`, `auth`, `custom_ip` fields change, through fixed partial
  PUTs. Passwords/PSKs/full controller records never enter the plan or update.
- Other guest Wi-Fi blocks a shared destination change. Apply verifies the site
  before enabling Wi-Fi; recovery verifies restored Wi-Fi before the site. Lost
  responses, mismatches and partial changes remain Uncertain, with explicit
  guarded recovery and no automatic retry/compensation. App readiness evidence,
  parent session/approval and bound family continuation are still required; this
  module is not mounted as a working public portal and does not create networks.
- Local HTTP entry must hand off to the verified HTTPS family origin; current
  hostname/HTTPS interception modes outside that supported contract require
  review. Existing Traefik owns LAN80/443. Never assume those listeners are free
  or silently replace the ingress or its trust configuration.

Authentik deployment update (2026-11-29):
The exact family callback is now appended to the existing provider as a strict
allowed authorization redirect; the original dashboard callback is preserved.
An unauthenticated verified-HTTPS code/PKCE request reaches Authentik's sign-in
flow. This verifies callback configuration/entry, not an actual family login.
Parent enablement/approval and user completion remain required. Other identity
providers still require their normal exact callback registration; no provider
administrator credential is stored or a second account directory created.

Parent API integration (2026-11-29, source only):
- Portal Wi-Fi discovery and stored preview now require the exact parent session
  and current saved Home Wi-Fi/controller/site. The browser sends only an ID and
  expected revisions. Metadata is bounded; unknown guest state stays unknown.
- Plans reuse the existing plan/operation journal and include the saved selection
  revision. Apply rechecks that selection and readiness after I/O. Parent verify/
  recovery can still inspect/restore the original plan after a new Home Wi-Fi
  choice; current site authority and owned-field drift checks remain required.
- Real readiness requires an approved current verified family sign-in, current
  configured preauthorization coverage and an actual bounded local entry response.
  Missing visitor entry/unsupported IPv6 allowance coverage remains unproved.
  No frontend/customer flag can override those dependencies. The actual guest
  entry and family continuation are still required before portal acceptance.
- Two focused real HTTP/TLS/owned-PG cases pass for new discovery/selection guards
  and existing DNS apply/recovery. The new positive HTTP portal apply, actual
  guest/phone flow and supported new network/Wi-Fi creation remain unverified.

### Browser entry source boundary, 2026-11-29

The app now mounts the legacy guest entry paths and a separate HTTPS family
entry. Untrusted redirect IDs select a current controller association only.
Caller return URLs, SSIDs and AP hints do not choose a Home or destination.
Ambiguous Home/site matches are rejected. A ten-minute private browser context
(source-only migration0107, cap32/Home) pins selected revisions and association,
then binds to the current verified family session and exact parent-confirmed
personal-device assignment. No MAC/hostname/IP becomes family authority.

The read API is `GET /api/family/wifi`; its returned `stage: family_entry` is an
entry context, not network access or a claim of browser-device possession. It
rechecks controller association and rejects reassociation, changed scope, stale
credentials, family revocation/session replacement or an unassigned device.
The entry handler does not implement a fake `/status` readiness echo.

Still required: explicit family confirmation and bounded guest grant/revocation
workflow, family/parent UI, actual private-IP ingress through existing Traefik,
preauthorization and DNS reachability, existing/new Wi-Fi provisioning and real
phone trust/connection verification. No deployed migration or router action is
implied by these source routes. HTTPS sign-in does not approve a MITM root.

Focused entry acceptance is recorded at
`/var/tmp/vantyr-family-entry-runtime-direct/result.json`: fixed-origin redirect,
no return-URL forwarding, no HTTP identity cookie, malformed MAC400, missing
HTTPS426 and absent/ambiguous Home409, no context rows created on rejection.
Both exact API cases passed against disposable PG16, owned container/secret
removed; the existing real-TLS UniFi adapter target passed14/14. These do not
prove a positive authenticated family-context read or a live guest grant.

### Family confirmation and recovery source, 2026-11-29

Family Wi-Fi preview/connect now reuse the existing plan and operation journal,
with current family/assignment/browser scope and a prior parent-applied portal.
The reviewed action requests60minutes and never retries uncertain writes. Parent
check/revoke is separate, requires current parent authority and a prior access
attempt, and survives family revocation. Source UI is built but undeployed.
Current exact HTTP/TLS/private-PG acceptance is in
`/var/tmp/vantyr-family-wifi-access-runtime-direct2/result.json` (three cases),
with14adapter cases in the companion runtime2 receipt. The applied portal and
verified family session are fixture prerequisites, not actual phone/OIDC proof.

Real ingress is still missing: Traefik exposes the app only by its public HTTPS
host. Next replace the old status-JSON readiness contract with a real fixed-origin
HTTP entry redirect check, not an echo handler. Parent portal preview UI, reviewed
existing/new Wi-Fi provisioning, ingress/preauthorization, automatic guest-grant
revocation/guarded router removal and actual phone trust/traffic verification
remain unfinished. No production migration or network action has been applied.

### Actual entry and parent controls, 2026-11-29

Readiness now tests the real redirect-only HTTP entry and exact HTTPS destination;
there is no status echo. The global HTTPS guard permits only canonical guest
bootstrap GETs, with no identity/session creation. All actual family APIs remain
HTTPS-only. Parent Router now reuses Home Wi-Fi selection and provides reviewed
portal before/after, prerequisite checks, explicit Apply, Check and Confirm restore.
Portal history is separate from DNS history. The local enforced-HTTPS entry,
family access/recovery and legacy DNS cases pass against owned PG16; the normal
production UI builds. See /var/tmp/vantyr-portal-entry-runtime-direct/result.json.
This is source-only and does not prove production guest/phone behavior.

The existing Traefik global HTTP redirect must be reviewed too: its default
priority wins before ordinary routers. The staged source overlay uses only the
canonical LAN guest GET route at20000, with global redirect retained at10000 after
checking other routers. No live change has been made. Current effective routing
has no other non-internal web routers; recheck before any restart. Pre-login
allowances, automatic guest closure, new Wi-Fi provisioning and actual phone
approvals/traffic remain unfinished. No readiness flag may bypass these gaps.


Bounded access/removal source update (2026-11-29): recurring family logins now
use migration0108's bounded latest access store, not the100-entry controller
configuration history. Parent-approved portal setup explicitly includes automatic
removal when current family/device authority is withdrawn. The app lifecycle owns
that removal even with optional web protection off. Unknown replies never cause
an automatic repeated write; the parent retains Check and explicit recovery.
Closed old reviews cannot revoke later access. Source/current acceptance and the
remaining production ingress/allowance/phone gates are in network-continuation.md.
Migration107/108 are not applied on Debian; a matching recovery image is required.


Deployment update (2026-11-29): the portal/access/removal source and concise UI
are now on Debian as dev-home-portal-candidate-20261129, schema108. The matching
recovery image was verified through106→108→recovery108→candidate108 on owned
resources before rollout. App health/readiness, public HTTPS/UI hash and account
identity passed; existing DNS and DB containers were preserved. This supersedes
the preceding source-only statement. No router/IdP/trust or Traefik change was
made. Captive entry/pre-login allowances, reviewed existing/new Wi-Fi and actual
family/phone acceptance remain unfinished. Full evidence and rollback identity
are in network-continuation.md.


Pre-login source update (2026-11-29): the existing portal plan can now include
reviewed exact IPv4 host allowances for the app and identity provider. Shared
services at those IPs are included, explicitly shown to the parent. No broad
fallback, IPv6 capability invention or silent router change. Source preserves
existing entries and handles owned apply/restore/conflicts with the current
session SDK;16real-TLS fixture transport checks pass. New source is not deployed.
The current shared Traefik route proposal is prepared and awaits its separately
requested restart approval because the proxy also serves unrelated apps. Exact
source, checks, rollout/recovery constraints and remaining phone acceptance are
recorded in network-continuation.md.


Pre-login deployment update (2026-11-29): the reviewed allowance UI/backend and
sealed destination binding are now deployed as dev-home-prelogin-candidate-20261129.
The matched recovery includes3-change restore support. Real HTTP/TLS/PG fixture
checks and image upgrade/recovery pass; public HTTPS serves the exact new UI,
DNS remains the same running process. This does not apply any UniFi setting or
verify a physical guest/phone. Shared welcome-page routing still awaits the
separately requested shared-proxy restart approval. Full receipts, caveats and
remaining existing/new Wi-Fi and device acceptance are in network-continuation.md.
