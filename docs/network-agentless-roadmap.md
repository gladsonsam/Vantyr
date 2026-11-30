# Vantyr — simple UniFi network visibility

Accepted product direction, 2026-11-30. This supersedes the enterprise Wi-Fi,
family captive portal, mandatory identity assignment and HTTPS interception
milestones as the default home-network product. Historical implementation and
acceptance records remain preserved; they do not define the new onboarding.
The old goal tool metadata still describes the superseded milestone.

## Product

Parents Docker-deploy Vantyr, create/sign into the admin account, connect UniFi,
select the networks to protect, and enable DNS/blocking after reviewing the
specific network changes. Clients join ordinary Wi-Fi using its existing
password. Internet access never depends on Vantyr family login, person/device
assignment, a captive portal, RADIUS, certificate installation, or a client app.

UniFi owns Wi-Fi, DHCP/routing/firewalls and its traffic classification. Vantyr
owns its maintained DNS resolver/filtering integration, parent controls,
category/blocklist lifecycle, observations, alerts and presentation. Router
integration is capability-aware; standalone DNS remains useful without UniFi.
No TLS decryption or exact HTTPS URL/content promise in the default product.

## Normal flow

1. Deploy Docker; create the parent administrator account.
2. Connect a supported UniFi console. Verify TLS, approve a console-specific
   certificate if necessary, discover sites/networks and actual capabilities.
3. Select existing networks. Prefer retaining existing Wi-Fi and addressing.
   Review/apply only DNS/DHCP/reachability changes needed by those selections;
   verify readback and actual UDP/TCP DNS reachability. Preserve unrelated rules.
4. Enable recommended blocking. Download lists automatically; retain last good
   lists and saved custom rules; show refresh/failure states without expiring
   working home protection solely because the controller/reporting is offline.
5. Discover devices automatically. Present inventory, observed domains, blocking
   reasons and available traffic/app data together. Person labels/groups are
   optional parent choices, not prerequisites for connectivity or protection.

## Deliverable slices

### 1. Safely leave the experiment

- The parent chose to remove the experimental Family Wi-Fi/network and use
  existing Dream WiFi. Remove only verified Vantyr-owned resources; preserve
  Dream credentials, ordinary Wi-Fi authentication and unrelated networks.
- Use the journaled owned-field recovery/transition machinery with current
  readback. Do not blindly replay historical site-wide portal snapshots.
- Preserve DNS on10.77.0.53, existing list/custom rules, other SSIDs, networks,
  VLANs, DHCP ranges, unrelated firewall policies and the shared Authentik service.
- Stop Vantyr-owned RADIUS/portal/proxy dependencies only after proving normal
  Wi-Fi, DHCP, DNS and internet access work and no remaining users depend on them.
- Preserve private custody, recovery receipts and compatible rollback until
  transition acceptance. Already installed phone certificates are not silently
  removed; provide optional cleanup instructions, no further trust requirement.
- Keep advanced historical recovery controls accessible while effects exist;
  do not merely hide the UI and leave live clients trapped behind the old flow.

### 2. Automatic inventory

- Reuse current verified, scoped UniFi client discovery; maintain inventory
  without manual device creation. Upsert exact per-Home router/client observations
  with source, last-seen and stale state; never silently transfer records across
  homes or merge different devices by hostname/IP alone.
- Handle DHCP address changes, absent names, wired clients, multiple sites and
  randomized MACs honestly. Support explicit merge/alias corrections where needed.
- Preserve parent labels, assignments and existing DNS/proxy observations.
  Unassigned devices receive network-default protection and useful activity.
- Connect DNS events to devices with address/time/network evidence, retaining
  unknown and ambiguous cases rather than fabricating identity.

### 3. UniFi traffic and DPI ingestion

- Inventory actual API/version/model support. The accepted Network 11.0.104
  console exposes a bounded read-only traffic endpoint with a requested 24-hour
  window, per-client/application byte totals and application/category IDs.
  The adapter retains unsupported/unavailable and stale states for other consoles.
- Prefer documented supported APIs. Any necessary session/legacy adapter must
  be narrowly version/capability bounded, read-only, TLS-verified and fixture tested.
- Capture only exposed fields: application/category identifiers, source device,
  time window and bytes/flows as available. Preserve source/version/window,
  observed timestamps and counter reset semantics; do not invent unavailable fields.
- Keep router cumulative counters distinct from interval totals and DNS event
  counts. Avoid double counting router totals and individual flows.
- Render partial/unsupported/stale sources clearly. Traffic identification is
  an observation/classification, not decrypted content or certain active usage.
- Docker does not automatically see gateway traffic. If supported flow export
  is useful, prepare its explicit router/exporter configuration separately;
  do not require port mirroring or a custom packet engine for baseline setup.

### 4. One useful Network surface

- Overview, Devices, Activity, Blocking, Alerts, Settings; reuse fleet/device hub
  rather than maintaining disconnected DNS/proxy/portal setup experiences.
- A device opens its current network state, categorized DNS activity, blocks,
  and available UniFi application/traffic history. Primary tables show only
  useful facts; technical DNS/transport/source details live in expanded rows.
- Activity supports refresh/live updates, filters and retention controls.
  Label domain lookups, identified apps, bytes and unknowns accurately; no
  invented browsing history, person attribution or time-spent precision.
- Blocking has one-touch recommended lists/categories, custom allow/block,
  actual download/application status, and clear reasons suitable for alerts.
- Remove family device sign-in, trust/enrollment, RADIUS and interception from
  normal onboarding. Keep any retained advanced code out of the default promise.

## Acceptance

Fresh Docker + supported UniFi: parent setup, chosen network DNS validation,
normal Wi-Fi join, automatic device appearance, real DNS activity/blocking and
actual supported router traffic/app data. No client installation or login.
Check unsupported capabilities, controller outage, restart, list refresh failure,
network isolation and counter resets. Preserve last good protection and clearly
mark observation freshness/limits. Test one representative real client; do not
claim all platforms/controllers or encrypted traffic contents are covered.

No live controller transition, service teardown or DPI support claim follows
from this roadmap alone. Current deployment/evidence is in network-continuation.md.

## Delivery evidence — 2026-11-30

Family SSID, its VLAN/network, owned RADIUS profile, three owned firewall policies,
and the three switch trunk memberships are removed. Other Wi-Fi/networks and
firewall semantics were compared before/after. Site guest destination and the
Vantyr-specific shared ingress exception were restored; normal HTTPS remains.
Family sign-in is disabled, saved Family network selection cleared, dedicated
RADIUS containers stopped with restart disabled, and in-process phone/proxy
configuration disabled. Recovery history/private keys are retained for audit;
shared Authentik and existing admin sign-in remain intact.

The new server imports router clients by exact Home-scoped canonical MAC,
preserves parent labels/assignments, and saves one latest scoped snapshot. The
parent sees Devices/Application traffic and per-device recent DNS by its current
observed address, with an explicit address-reuse limitation. Fleet devices link
to the same network activity. Router setup retains ordinary connect/select/
reviewed-DNS controls, without presenting captive portal, trust or Wi-Fi identity
steps as normal setup. Source/tests/build/deployment receipts are in the latest
continuation entry; this does not claim every console version was tested.

Future corrections such as randomized-MAC merging remain explicit parent actions;
there is no automatic hostname/person identity merge. Traffic names are router
classification, not exact browser URLs, decrypted content or time-spent evidence.
