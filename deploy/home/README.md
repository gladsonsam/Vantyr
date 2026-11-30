# Home installation

This package is for a **new installation**. It is not the upgrade procedure for
an existing database. The local development image passed fresh Compose account setup, automatic DNS
connection/reporting, custom blocking, same-credential renewal, saved-settings
operation during an app outage and restart acceptance. The source Dockerfile's full release
build remains separate from that development image assembly.

From this directory, run `cp env.example .env` and `chmod 600 .env`.
Set a random hexadecimal `POSTGRES_PASSWORD` and the server's concrete LAN
address as `DNS_LISTEN_ADDRESS` in a private `.env` file beside this Compose file.
The dashboard defaults to localhost HTTP. Use an HTTPS reverse proxy for remote
access and set `ENFORCE_HTTPS=true` after connecting it. Set `DASHBOARD_ADDRESS`
explicitly if a different bind is required. Build the image on the development/
build host, not on the Debian runtime VM, then load or pull it onto Debian and
set `VANTYR_IMAGE` in the private environment file.

On the build host: `docker build -f server/Dockerfile -t your-vantyr-image .`.
On the runtime host: `docker compose --env-file .env -f compose.yaml up -d --no-build`.
Open the dashboard, create the parent account, then choose protection settings.
No gateway IDs, service tokens or public domain are needed for the internal
connection. DNS waits for account/home setup before opening its listener.

In **Network → Router**, connect UniFi and choose an existing Wi-Fi or review a
new Family Wi-Fi. Creation and activation are separate approvals. The router
owns DHCP; Vantyr supplies DNS and the family welcome page. Family members use
the configured identity provider, then follow the phone's certificate and
connection-app steps. Device-owner approvals still happen on the phone.

The app creates the private service credential, scoped to DNS settings,
reporting and renewal. It never grants proxy access or person identity. DNS
reads its credential through a read-only control volume, and stores cached
lists and durable settings separately. The last saved settings keep working
when the app restarts. A parent-authorized reconnect can replace a broken
credential without restarting DNS. Existing operator DNS configurations are
not overwritten by first-run setup.

Keep the database and named volumes when upgrading. Web-protection signing keys
live in the separate private `web-keys` volume. The source package now includes
the optional app-owned listener on the server's explicit LAN address, TCP15354;
it starts only for saved, supported device setups. Fresh Compose acceptance
verifies that web protection reads the actual bundled DNS settings and stays
disabled before enrollment. Actual installed-phone connection/trust and complete
Wi-Fi/portal onboarding remain unverified.

Private phone setup requires `PUBLIC_BASE_URL` set to the app's HTTPS origin and
`TRUSTED_PROXY_CIDRS` containing only its actual HTTPS terminator peers. Do not
trust a whole LAN or copy an assumed Docker address. The app rejects forwarded
HTTPS headers from other peers. No signing key is shared with DNS or a phone.
Network → Web protection also provides a private setup code for recovery or
networks without the family welcome page. The phone owner explicitly approves
its certificate and maintained sing-box connection.
A saved, parent-selected Home Wi-Fi scope can select that connection automatically;
legacy manual mode remains explicit. This is not proof of installed-phone behavior.
The requested [family portal](../../docs/network-parent-portal.md), existing/new
network and Wi-Fi creation, and supported mobile installation/traffic acceptance
remain in progress. Starting this package changes no router, firewall or device
trust.

For an initial99→100 upgrade only, `rollback-0100.sql` can restore the former
credential CHECK after stopping the newer services. It verifies the exact
migration checksum and refuses if renewable credentials exist. Once renewal is
in use, retain a schema100-compatible image or apply a reviewed forward fix.
Never restore an old database dump over newer data just to roll back an image.

The source Home package includes a small `welcome` service using the same Vantyr
image. It publishes only the configured LAN address on TCP80 and redirects
canonical Wi-Fi entry GETs to the configured HTTPS family page. It has its own
Docker network and no database password, credentials, keys or state mounts. It
starts no dashboard, DNS, proxy, background jobs or account service. Without
`PUBLIC_BASE_URL`, it returns an unavailable response and cannot complete family
sign-in. A secure app address is still required; this does not install trust or
provide a public TLS certificate automatically.

Existing installations are not changed by this source addition. Use an image
containing `--home-entry` support; older images do not provide this mode. The
normal fresh Compose command starts the welcome service automatically. TCP80
must be free on the chosen LAN address; Docker refuses a conflict rather than
replacing another listener. Only parent-reviewed router setup points a Wi-Fi
network at this entry. It never changes Wi-Fi, device access or trust by itself.

For an existing Traefik HTTPS deployment, `portal.traefik.yaml` is an optional

overlay for the private captive entry. It profiles the standalone welcome
service out by default, so it does not compete for the proxy's TCP80. Set `DNS_LISTEN_ADDRESS`
to the app's configured concrete LAN address and `VANTYR_TRAEFIK_SERVICE` to its
already-working Traefik service name. It forwards only canonical guest-entry
GET paths on the existing HTTP entrypoint, with private IPv4 source filtering;
it adds no host ports, HTTPS interception, trusted peers or TLS bypass. Do not
attach the public route's redirect-to-HTTPS middleware: Vantyr's handler sanitizes
the hint and redirects to the configured HTTPS family route itself. All actual
sign-in, cookies and confirmation remain on the existing HTTPS route.

If the HTTP entrypoint has a global redirect, its default maximum priority wins
before this route. Keep that redirect enabled, but explicitly set
`--entrypoints.web.http.redirections.entrypoint.priority=10000`; this narrowly
matched guest route uses priority20000. First inspect the effective routers and
verify every other non-internal HTTP router remains below10000. If that is not
true, stop and review the actual routing change instead of disabling HTTPS or
silently changing another application. This static setting requires a reviewed
Traefik restart and its own configuration backup. It requires separate approval when the proxy serves other applications. See the documented
[entrypoint redirect priority](https://doc.traefik.io/traefik/reference/install-configuration/entrypoints/).

Review the merged Compose configuration before using this overlay with the
matching app image. It is not yet a verified production rollout and does not
configure router preauthorization, create a Wi-Fi network, approve a certificate
or prove guest-device reachability. Keep the prior compatible image and private
backups. After schema109 is applied, older108 images are not matching rollback artifacts. Keep
the explicitly matching recovery artifact, including support for recovering
issued Wi-Fi access; never silently discard its latest access records.

The route and source filter use Traefik's documented
[rules](https://doc.traefik.io/traefik/reference/routing-configuration/http/routing/rules-and-priority/)
and [IPAllowList](https://doc.traefik.io/traefik/reference/routing-configuration/http/middlewares/ipallowlist/)
with its default remote-address strategy. The
[UniFi external portal flow](https://help.ui.com/hc/en-us/articles/31228198640023-External-Hotspot-API-for-Authorization-Clients)
provides redirect hints; Vantyr still requires verified family identity and an
exact parent-confirmed device assignment before a reviewed access attempt.

The existing-proxy opt-out uses [Compose profiles](https://docs.docker.com/compose/how-tos/profiles/):
services without profiles start by default; profiled services stay off unless
explicitly selected. Do not enable the `standalone-entry` profile while Traefik
already owns the same address/port.
