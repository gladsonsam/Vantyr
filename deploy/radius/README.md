# Personal Wi-Fi authentication

This sidecar uses FreeRADIUS's maintained EAP-TTLS/TLS and RADIUS proxy engines.
It delegates PAP account validation to a configured identity provider, without a
second user/password directory. It is an integration component in development,
connected to the parent setup API in source. Pilot sidecars are deployed; the
SSID switch and real-phone acceptance remain pending.

Setup must supply a private read-only `/run/vantyr-radius` directory containing:

- `server.key`, `server-chain.pem`, `ca.pem`: purpose-specific server identity.
  Never use the upstream image's sample certificates. Phones must validate the
  server name and CA before transmitting a password.
- `nas-clients.conf`: exact selected NAS addresses with generated
  profile-specific shared secrets (48 hexadecimal characters from 24 random bytes for gateway compatibility), `require_message_authenticator = yes` and `limit_proxy_state = yes`.
- `provider.conf`: the scoped `home_server vantyr_provider` address, port and
  secret, with `require_message_authenticator = yes`. Password-based Authentik
  currently supports PAP. Use a protected local provider connection; this
  component does not offer remote plaintext RADIUS as a secure transport.

Only TTLS is enabled; PAP received outside its inner tunnel is rejected. Reply
attributes are restricted to opaque Class. VLAN assignment, person grants,
inspection enrollment and network access approval stay separate. A successful
Wi-Fi exchange does not prove a phone installed the inspection CA or connected
sing-box. Captive browser handoff, OIDC identity binding, credential renewal,
accounting and reviewed UniFi profile provisioning remain required integration.

The runtime must bind host UDP1812 only on the reviewed interface and allow only
the selected NAS sources. Do not publish it on all host interfaces or expose a
private provider port. Use a read-only root filesystem, bounded private writable
runtime directories, dropped capabilities and no-new-privileges after actual
non-root startup is verified. A production Compose service is intentionally not
added before these deployment checks and automatic private configuration exist.

Upstream: [FreeRADIUS 3.2 EAP configuration](https://github.com/FreeRADIUS/freeradius-server/blob/v3.2.x/raddb/mods-available/eap),
[inner-tunnel proxy](https://github.com/FreeRADIUS/freeradius-server/blob/v3.2.x/raddb/sites-available/proxy-inner-tunnel),
[Authentik RADIUS capabilities](https://docs.goauthentik.io/add-secure-apps/providers/radius/).

## Isolated wire check

Run from the repository root with Docker, OpenSSL and the maintained
`eapol_test` utility available:

```sh
python3 deploy/radius/tests/ttls_proxy.py --eapol-test /path/to/eapol_test
```

The runner builds these exact configs and creates an owned private bridge,
a synthetic PAP provider, an ephemeral CA and a loopback-only NAS port. It checks
valid credentials, bad passwords, server-name and CA validation, rejected PAP
outside the tunnel, attribute filtering and provider outage. The NAS sidecar
runs as the invoking non-root UID with a read-only root filesystem and no
capabilities. Cleanup verifies exact owned IDs; cleanup errors fail the gate.
No router, host trust, real user password or production database is involved.
Private logs contain synthetic test keys/credentials; only use fixture accounts.

Current evidence: all six wire cases passed on an isolated Debian test bridge,
with the invoking non-root UID, read-only root filesystem, dropped capabilities
and no-new-privileges. The valid exchange also verified that an unapproved VLAN
attribute from the provider was stripped. Containers, bridge and private fixture
files were removed; source hashes stayed unchanged. This proves the component's
fixture behavior, not real Authentik provisioning or a phone joining Wi-Fi.
Vantyr setup integration and physical Android acceptance remain unfinished.

## Account-server deployment adapter

`authentik_setup.py` prepares and applies a separate RADIUS application/outpost
through verified, bounded normal Authentik API calls. It copies explicit positive
group access from the selected existing application and retains the chosen
existing authentication flow, including MFA. It refuses unsupported policy/flow
shapes. No user/group/password directory is cloned. A temporary administrator
credential authorizes setup; only Authentik's generated non-admin outpost token
is kept for runtime. The private receipt records intent before each single POST;
unknown acknowledgements are not retried or adopted by name. Recovery checks
owned objects and refuses intervening edits.

The normal parent authorization UI for fresh account-server installation is
still unfinished; this operator adapter is not a claim of a complete fresh
Docker onboarding flow. Do not add administration scopes to family sign-in.

`runtime_bundle.py` generates separate Wi-Fi authentication CA/server material,
exact selected-NAS configuration and private service environment files. The
inspection CA is not reused. `compose.yaml` publishes only the adapter's reviewed
LAN UDP1812 address; the PAP provider remains private. Docker assigns the private
bridge subnet; supply that observed subnet to account-server preparation.
Normal runtime is non-root, read-only, capability-free and bounded. Configure
ownership of generated mounts for UID10001 without broad host permissions.

A new server-side private configuration file is consumed through
`VANTYR_PERSONAL_WIFI_CONFIG`; only safe setup metadata and the public Wi-Fi
certificate leave its boundary. Phone trust/inspection and person/device binding
remain separate verified steps. Automatic certificate renewal and initial
sidecar orchestration still need completion; current 90-day leaves must not be
left to expire as an unmentioned operational requirement.
