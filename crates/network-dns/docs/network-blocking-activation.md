# Managed list activation

The list picker uses the existing DNS management API and subscription runtime.
A saved selection only becomes active after the DNS worker downloads, validates,
compiles and durably publishes the complete candidate. The UI must use the
reported config version/digest and source outcomes to distinguish pending,
applied and failed states.

## Catalog and selection

`GET /api/network/households/{hid}/dns/blocking/catalog` requires the existing
household Network administrator grant. It returns a version, recommended IDs,
and small list records with source metadata, category, project/licence links
and the exact `source` object for an existing `add_list` operation. There is one
recommended baseline (`hagezi-light`); optional lists are individually selected.
The catalog does not download list content into the server.

A single `PATCH /api/network/households/{hid}/dns/management` carries
`expected_config_version` and all required `add_list` / `set_list` operations.
Use `set_list` when the ID already exists, and do not add the same ID twice.
Removing/disabling a source is explicit and goes through the same atomic
worker publish. Existing local file sources remain local and cannot be replaced
by a managed source with the same ID.

The catalog's fixed IDs are reserved to their actual HTTPS raw-file URL and
ABP format. Custom lists use other IDs. The existing URL validation and vetted
fetcher retain public-address/redirect/size checks; there is no new downloader,
parser, policy engine or scheduler. Daily updates use the existing scheduler;
failed fetch/compile candidates do not replace last-known-good material.

## Initial worker enrollment

The running DNS service needs both explicit CLI options:

```
--subscriptions /var/lib/vantyr-dns/subscriptions.options.json
--dns-management /var/lib/vantyr-dns/management.options.json
```

The subscription options contain an operator-owned writable cache directory and
an empty list of operator-local remote sources:

```json
{"cache_path":"/var/lib/vantyr-dns/subscriptions","sources":[]}
```

The management file is owner-private (0600), contains no bearer itself, and
references another owner-private credential file. It uses the existing verified
HTTPS origin, household and DNS gateway IDs:

```json
{
  "origin":"https://operator.example",
  "credential_file":"/var/lib/vantyr-dns/management.credential",
  "household_id":"<existing household UUID>",
  "gateway_id":"<existing DNS gateway UUID>",
  "poll_interval_secs":5,
  "endpoint_verification":false
}
```

Issue that credential through the existing authenticated admin API with
`read_dns_management` and `report_dns_status`. An events-only credential cannot
be promoted or reused without these scopes. Keep events reporting configured
independently; do not add `read_policy` or create device/person bindings for
list activation. Endpoint verification defaults OFF independently of management.
Only explicit `endpoint_verification:true` attempts its report/challenge calls,
which require their own scopes and are not prerequisites for list application.

With no desired config (server version zero), management leaves local settings
unchanged. The first saved config overlays only the six supported cache fields
and denial mode, while preserving policy profiles/rules, binds, upstreams,
trust, hosts-file/CIDR options and device mappings. When the local supported
cache/deny settings are non-default, seed equivalent runtime settings in the
same normal admin PATCH. Absent local cache/deny settings resolve to exactly the
management defaults: cache enabled, 4096 entries, four nullable TTL bounds, and
NXDOMAIN denial. SafeSearch remains local when unmanaged.

Keep the current config, worker identity and durable state; do not discard the
bundle merely to enroll management. Use the existing private last-known-good
rollback path. The subscription engine has a limit of 32 MiB of list sources and
1,000,000 rules in total. The three current suggestions total 5,032,404 bytes in
the 2026-11-28 official raw-file response headers (Light 2,058,618; NSFW
1,916,367; Gambling Mini 1,057,419). A list that does not fit keeps its
previously applied content, or contributes nothing when it is new, and says so
in its own status; the rest is still applied.
Failures must remain visible instead of displaying a saved selection as active.

## Blocking reasons and categories

DNS event storage already retains `filter_blocked`, `filter_source_id` and
`filter_source_kind`. The read projection adds `block_category` and
`block_list_title` only when the event is actually a blocked filter observation
and its matched source ID is in this catalog. Unknown/custom and non-blocking
observations return null.

The baseline is labelled `mixed`: its domains can be ads, trackers or threats.
The product must not claim which of these is true for an individual domain.
Optional list-purpose categories are `adult` and `gambling`.
These are source provenance, not independent content analysis. Future alerts
can match stable source IDs; no external alert delivery is enabled by this
feature. No wire or database schema migration is needed for these read fields.

## Existing policy-age boundary

List management does not renew household policy authority. Standalone config
currently defaults to `stale_after_secs:86400`; the original bootstrap policy
publication time is persisted and survives restarts. The policy engine fails
closed after this horizon. Subscription updates and management commits preserve
that timestamp intentionally. An operator must resolve the actual policy-age /
publication-authority choice separately; refreshing lists is not a policy
freshness workaround. Inspect the persisted bundle for the actual deadline.

## Local appliance persistence

An operator-local configuration can explicitly set `stale_after_secs: 0` to
keep saved choices active until changed. This does not refresh publication
times, extend an exception or rewrite a list's fetch age. Controller-published
policies still require a positive lifetime at publication and compilation.
Downloaded lists retain their independent bounded update/LKG/staleness behavior.
The home appliance deployment selects this local mode explicitly; old omitted
settings retain their previous behavior.
