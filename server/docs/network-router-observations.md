# Router observations

Normal client connectivity needs no Vantyr family sign-in, agent, certificate or
proxy app. These parent-only observations combine UniFi classification with DNS;
they do not decrypt HTTPS or establish a person's identity.

## Collection and storage

The existing stored, verified, site-scoped UniFi session reads active clients and
`GET /proxy/network/v2/api/site/{site}/traffic?start={ms}&end={ms}&includeUnidentified=true`.
The requested interval is the preceding 24 hours. Network 11.0.104 was exercised
against the deployed console and verified-TLS fixture. Other versions are
capability checked: unsupported/denied/unavailable sources are explicit. A failed
collection retains the last successful snapshot with its original timestamp.

Only normalized fields are saved. Migration 0112 has one latest snapshot per
Home/controller/site, current connection revision, server observation time, a
composite scoped controller FK and a 1 MiB JSON object bound. Collection is
serialized through existing controller I/O admission, runs every 90 seconds,
pages connections, and rechecks revision/credential version before commit.
No credential, raw controller response, page URL or packet content is saved.

Devices are discovered by exact Home-scoped canonical MAC. Existing parent labels
and assignments are preserved. Automatic insertion is bounded to 4096 devices per
Home; observations without an inventory ID remain observations. Randomized MACs,
shared addresses and hostnames are not automatically merged into person identity.
Application/category labels come from the controller's versioned factual catalog;
unknown IDs remain unknown. Bytes are the router's requested-window totals, not
independent flow captures or precise time spent in applications.

## Parent API

All routes use the existing `/api` prefix and `network_admin` authorization.
Mutation uses dashboard CSRF and current parent authority. No worker credential
or new family login is required.

- `GET /network/households/{hid}/router-observations`: `server_as_of`, `sites`,
  `truncated`. Each site includes `connection_id`, `router_label`, `site_id`,
  `observed_at`, `stale` (180 seconds) and `snapshot`. Only current connection
  revisions and selected sites are visible. At most 32 sites / 1 MiB response.
- `POST /network/households/{hid}/controllers/{cid}/observe`: refresh existing
  read-only observations; coalesces snapshots younger than 15 seconds, bounded to
  90 seconds. It never changes Wi-Fi, DHCP, DNS or firewall settings.
- `GET /network/households/{hid}/router-observations/devices/{did}/dns`: requires
  exactly one address in a fresh current snapshot. Returns `address`, the latest
  40 DNS `events` from 24 hours, `truncated`,
  `evidence: "current_router_address"`, `address_history_unknown: true`.
  Events contain nullable `domain`/`allow`, `reason`, `observed_at`. This is an
  address activity view; historical client address ownership is not proven.

Snapshot fields: `clients`, `applications`, `traffic_status`, `window_start`,
`window_end` (Unix milliseconds). Client fields: controller `id`, nullable
inventory `device_id`, canonical MAC `canonical_key`, parent `label`,
`router_label`, nullable `address`/`network_id`/`wired`/`last_seen` (Unix seconds),
`applications`. Application fields: `application_id`, `category_id`, nullable
`name`/`category_name`, nonnegative `received_bytes`/`transmitted_bytes`.

The Network Devices page and Fleet share the scoped snapshot query. Device links
open the actual observed site and retain URL selection/back navigation. UI polling
reads saved snapshots every 30 seconds; only Refresh requests a controller read.
Old advanced experiments remain historical code, not normal onboarding.

## Accepted limits

No all-model guarantee. The current adapter uses supported session credentials;
an API-key-only controller does not gain an invented session capability. Active
client inventories and retained snapshots are bounded, not a historical record of
every device ever seen. A secondary DNS may receive queries Vantyr cannot log.
Controller classification may remain generic SSL/TLS or QUIC. Observation freshness
and router `last_seen` never prove Vantyr enforcement, exact browsing or identity.
