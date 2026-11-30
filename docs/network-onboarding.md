# Vantyr Network — BYOD onboarding roadmap

> Scope update, 2026-11-30: the default product is normal Wi-Fi + DNS + UniFi
> inventory/traffic visibility. See [the accepted roadmap](network-agentless-roadmap.md).
> Earlier portal, RADIUS, trust and inspection milestones below are historical
> or optional advanced work, not prerequisites for the new default flow.

Status: active parent-home milestone. Parent account, DNS setup/renewal and
UniFi connection/review foundations are deployed; mobile web protection and
trust installation are not complete. Source plans alone never authorize router
traffic changes or device/host trust installation.

Latest parent-first direction: [family portal and network/Wi-Fi setup](network-parent-portal.md).
The existing/new network and Wi-Fi, one family account and guided certificate
portal are explicit outstanding requirements; current DNS setup alone is not
completion of that flow.

## Responsibilities

- UniFi owns Wi-Fi admission, routing, firewall enforcement and router DHCP.
- The configured identity service owns accounts and credential verification.
  Parent administration reuses existing dashboard accounts, including local
  parent login. Existing OIDC-backed current-person proof stays separate from
  explicitly parent-authorized device configuration.
- Vantyr owns filtering policy, device enrollment, scoped gateway/client credentials,
  proxy provisioning, inspection certificate lifecycle and connection verification.
- The device owner approves configuration and certificate trust when required by
  the operating system. Network enrollment grants no monitoring or remote control.

Wi-Fi authentication and HTTPS inspection are separate trust relationships. A
certificate accepted for an Enterprise Wi-Fi authentication server does not by
itself establish trust in the inspection authority or configure a web proxy.

## Administrator setup

1. Register DNS and Proxy workers using distinct scoped credentials.
2. Configure the network once to advertise the intended DNS endpoint; DHCP stays
   on the router. Proxy routing and any bypass-prevention rules remain explicit
   administrator-controlled steps, not automatic network changes.
3. Keep verified-person OIDC setup optional for the home administrator/device
   flow. It remains required wherever an existing feature claims verified
   current-person identity; parent login is not that evidence.
4. Initialize a unique inspection authority with encrypted private-key custody.
   Generate certificates with maintained PKI libraries; export only public trust
   material through client-facing enrollment interfaces.
5. Choose inspection scope and temporary compatibility exceptions, then run a
   one-client verification before broader deployment.

## Parent-home mobile flow — maintained client deployed, phone acceptance pending

1. In the app, choose the device and its family settings.
2. Open one private setup link/QR on that device. Device-only credentials,
   routing/trust material and renewal belong inside the setup flow.
3. Review and approve the actual OS configuration/trust changes. DNS, proxy
   transport and inspection authority are separate checks behind one product UI.
4. Verify actual DNS and supported inspected web traffic before showing its
   coverage. Show compatibility gaps accurately and retain an easy removal path.
5. Renew credentials/leaves automatically. Root trust changes require the
   platform's approval; retirement alone does not remove installed trust.

The existing worker credential store already supports a device binding without
verified-person evidence. The existing person-purpose server issuance path
requires a live OIDC-backed person/session. Migration0102 and the
home-device API now provide parent-authorized device credentials and renewal
independently. The private QR/link, phone guide and authenticated remote-profile
delivery are now integrated in source. Real server/HTTPS checks cover private
handoff, renewal and removed-device rejection; phone installation, actual mobile
transport/trust remain unfinished. The Home Wi-Fi and maintained-client guide are deployed; see current continuation evidence. Keep persistent household/device authorization separate from
person sign-in; a parent's logout should not expire saved home settings. Do not
fabricate a person, repurpose a gateway token as a client credential, or weaken
existing person-purpose validation.

The user confirmed Apple and Android devices are available, and subsequently
said a separate iPad test is unnecessary for the first pass. Share the Apple
setup where supported; retain Android separately. This Linux host has Android
emulators; iOS build/render evidence is not implied. Core service work is
independent of the device-specific installation and actual traffic checks.

The shared domain-list engine now also enforces proxy HTTP/CONNECT and inner
inspected requests, with list/service provenance. The app-owned Home service
now composes accepted saved settings, lists and current device credentials;
settings replacement and removal have real local traffic evidence. A generated,
verified-TLS outbound passed a real local interoperability check with the
official sing-box1.14.6 core; that does not prove its phone app or TUN setup.
The user chose the maintained Apple/Android sing-box clients for the connection layer
([remote-profile contract](https://sing-box.sagernet.org/clients/general/));
Vantyr generates private settings and guides the required OS approvals. No new native client or device
trust has been installed. Keep configuration delivery and renewal private and
separate from the browser/OS trust and inspected-traffic checks.

Use maintained transport/PKI engines and verify the selected platform path:

- Apple's [HTTP CONNECT proxy configuration](https://developer.apple.com/documentation/network/proxyconfiguration/init%28httpconnectproxy%3Atlsoptions%3A%29)
  accepts TLS options; absent options mean cleartext proxy transport. Set and
  verify secure transport explicitly. Its TCP scope does not prove UDP coverage.
- Apple's [Wi-Fi payload](https://developer.apple.com/documentation/devicemanagement/wifi)
  describes proxy/PAC and credential configuration. Saved payload fields are not
  evidence of installed trust, authentication or actual encrypted proxy traffic.
- Android's [network security configuration](https://developer.android.com/privacy-and-security/security-config)
  makes user-CA trust app-dependent for modern apps. Installing a CA cannot be
  claimed as whole-device inspection. Resolve coverage with actual supported
  clients and platform evidence; retain the requested device scope.

## Verified-person BYOD flow — existing, separate purpose

1. Open an enrollment URL or QR code and sign in with an existing account.
2. Register the device without treating its owner as its verified current user.
3. Obtain a short-lived enrollment grant and platform-appropriate setup package.
4. Apply proxy configuration and public certificate trust through explicit,
   reversible user approval; no private signing key leaves the signer.
5. Verify DNS, authenticated proxy routing and HTTPS inspection independently.
6. Provide sign-out, device revocation and configuration/trust removal.

The target is a short guided BYOD experience, including unmanaged personal
computers. Platform-specific installation steps must be tested and reported
accurately; there is no universal browser permission that configures every app.
Modern mobile setup is current work, not a deferred extension.

## Implementation sequence and acceptance evidence

- [x] Gateway credential issuance, expiry, rotation, revocation and authenticated
  heartbeat API; missing or wrong credentials cannot impersonate a worker.
- [x] Automatic unique CA initialization, encrypted recovery, public export,
  short-lived leaf issuance, rotation and retirement. Real certificate chain,
  hostname and expiry validation tests; no verification bypass.
- [x] End-to-end Proxy inspection using the accepted signer, with scoped
  no-inspection exceptions and safe failure behavior.
- [ ] Complete exact live OIDC-origin enforcement on the existing BYOD binding
  and purpose-bound `dns_setup`/`proxy_setup` grant/session service. Root now
  persists immutable dashboard authentication provenance and has actual callback,
  local-password, upgrade and revocation evidence. Enrollment/proxy consumers
  still need paired validation: the earlier stored `oidc_session` label alone
  cannot prove the authorizing login used OIDC. These services issue receipts,
  not delivered setup packages, installed client trust or traffic verification.
- [ ] Extend that service with managed public trust material, device provisioning
  and independently tested setup/coverage verification; do not create a second
  identity authority or equate grant consumption with installation.
- [ ] Reversible Windows/Linux provisioning via distinct opt-in permissions and
  setup packages. DNS-only devices need neither an inspection CA nor an agent.
- [ ] Verification canaries distinguish saved, reported, applied and verified;
  a downloaded certificate or successful login is not proof of traffic coverage.
- [ ] Shared-device sessions expire and return to the configured device default.
- [ ] Optional UniFi/RADIUS compatibility spike using an established RADIUS
  service, not a Vantyr-written EAP implementation. Confirm supported EAP methods,
  identity integration and accounting before claiming single-sign-in behavior.
- [ ] Recovery and revocation rehearsal: remove proxy settings and client trust,
  revoke credentials, preserve audit evidence and restore prior connectivity.

Inspection authority retirement does not itself remove certificates from client
trust stores. Public server-leaf renewal under an unchanged trusted authority is
separate from changing a root trust anchor. Record both operations accurately.

## Network-controller integration roadmap

UniFi is the first optional network adapter. The native DNS and Proxy workers
must remain usable without a controller integration. Credentials and live
controller testing are not available yet; initial acceptance uses documented
API contracts and isolated simulated controllers.

- [x] Discover application version, site scope and supported API capabilities
  through the official versioned Network API; distinguish missing permissions,
  unsupported operations and unavailable controllers.
- [x] Import bounded network/client observations, including IPv4/IPv6 and VLAN
  context, without treating MAC/IP associations as authenticated person identity.
- [x] Build a deterministic setup plan for explicitly selected networks. Include
  current values, proposed DNS settings, dependencies, conflicts, verification
  steps and restoration values. Preserve split DNS and unrelated settings.
- [x] Detect gateway-managed, switch-managed and externally managed networks;
  report manual steps when the installed API does not support a requested change.
- [x] Exercise preview, stale-plan rejection, idempotency, verification and
  conflict-aware rollback against simulated controllers before live testing.
  This acceptance is the bounded read-only/pure-planner/in-memory foundation
  through `c371c377`, with 25 tests and scoped clippy reported in the integration
  acceptance record; it is not a live write or parent orchestration contract.
- [ ] Add explicitly authorized controller writes only for supported operations;
  never assume creating a network, changing VLANs or changing firewall policy is
  necessary to enable DNS. Router DHCP remains the DHCP service.
- [ ] Test read-only discovery with operator-provided credentials, then review a
  concrete network-specific plan before any live configuration changes.

Network credentials are distinct from gateway-worker and user credentials, and
are encrypted, redacted and scoped to the selected controller/site. Controller
HTTPS must be verified; an explicitly trusted local certificate is preferable
to disabling verification. Discovery is read-only by default. Unknown versions
or schema fields must never trigger speculative configuration writes.

Wi-Fi admission, proxy setup and inspection trust remain separate operations:
controller automation does not install a CA on BYOD devices. Drift detection
reports changes; unattended reconciliation requires a separate explicit opt-in.

Primary API guidance:
[official API overview](https://help.ui.com/hc/en-us/articles/30076656117655-Getting-Started-with-the-Official-UniFi-API)
and [versioned Network API documentation](https://developer.ui.com/network/v10.6.109/gettingstarted).
The actual controller's documentation and capabilities are authoritative; the
linked example version is a scoping reference, not a minimum-version promise.

## Identity integration constraints

The existing identity provider's RADIUS protocol compatibility must be validated
against the chosen Wi-Fi authentication method. Username/password Wi-Fi login,
OIDC browser login and proxy authentication are different protocols even when
backed by the same accounts. Network association alone must not grant adult
policy privileges or prove the current person on a shared device.

Pinned applications, independent trust stores, encrypted DNS, QUIC, VPNs and
traffic outside the configured path remain explicit coverage limits. The product
must show what was verified rather than promise universal interception.
