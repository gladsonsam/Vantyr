# Cache freshness and upstream selection: pinned-library source assessment

**Scope and basis.** Read-only assessment against parent commit
`229f93bf01061334df0fc9580eeb3f1d05b61319`. The dependency is the already-pinned
`hickory-resolver 0.26.4` in `Cargo.lock`, inspected at
`/home/operator/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/hickory-resolver-0.26.4/src`.
No code, config field, HTTP surface, dependency, cache layer or scheduler was
added, changed or run for this assessment, and no build or test was executed.
Catalog row statuses are unchanged here: [CAC-02](network-dns-capabilities.md)
stays `Missing` and [UP-06](network-dns-capabilities.md) stays
`PartialRuntime`.

**Citations.** Each claim carries a module+symbol anchor against the pinned
source plus a docs.rs source link for the same version; the line numbers match
the pinned bytes. Base for every link below:
`https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/`.

## 1. CAC-02: optimistic stale serving with bounded answer TTL

`ResponseCache::get` is the only read path: it looks up a `Query`, returns
`None` when `!entry.is_current(now)`, and otherwise returns a lookup whose TTLs
have been **decremented** by elapsed time (`cache.rs` —
`ResponseCache::get`/`Entry::is_current`/`Entry::updated_ttl`,
[get #113-120](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/cache.rs.html#113-120),
[is_current/updated_ttl #231-315](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/cache.rs.html#231-315)).
`is_current` is the single comparison `now <= valid_until`: an entry is fresh
or unavailable through this read API, with no stale window, no grace period and no refresh callback.
Insertion computes one deadline `valid_until = now + ttl`
([upsert_clamped_ttl #92](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/cache.rs.html#92))
and strips EDNS (`message.edns = None`,
[#72](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/cache.rs.html#72)).
The library's own regression test states the expiry outcome outright: after the
clamped lifetime, `cache.get(...).is_none()` and "a new upstream lookup will be
issued"
([test_positive_min_ttl_clamps_record_ttls #621-670](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/cache.rs.html#621-670)).

`CachingClient::inner_lookup` confirms the miss behavior: a cache hit returns
immediately, while on a miss it awaits a real upstream lookup
(`client.client.lookup(...).first_answer().await`) before any answer exists
(`caching_client.rs` — `inner_lookup`,
[cache hit/miss #172-195](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/caching_client.rs.html#172-195);
`lookup_from_cache` is a thin `cache.get` wrapper,
[#292-313](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/caching_client.rs.html#292-313)).
There is no stale-then-revalidate branch. The maintained `Resolver`'s general
record lookup entry point is `lookup(name, record_type)`
(`resolver.rs` — `Resolver::lookup`,
[#155-162](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/resolver.rs.html#155-162)),
and its public cache controls remove entries: `clear_cache()` and
`clear_lookup_cache(name, record_type)`
([#239-254](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/resolver.rs.html#239-254),
[#345](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/resolver.rs.html#345)).
`DnsRequestOptions` (the options actually passed down) has no stale/serve-expired
or refresh flag ([dns_request.rs #18-49](https://docs.rs/hickory-proto/0.26.4/src/hickory_proto/op/dns_request.rs.html#18-49)).

TTL minima and maxima are freshness-lifetime bounds, not a stale-serving
window. `positive_min_ttl`/`positive_max_ttl` (and their negative counterparts)
bound positive record TTLs and derived positive/negative cache lifetimes
(`config.rs` — `ResolverOpts` bounds
[#552-575](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/config.rs.html#552-575);
`cache.rs` — `clamp_positive_ttls`/`TtlConfig`
[#122-193](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/cache.rs.html#122-193),
[#346-417](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/cache.rs.html#346-417)).
Raising a minimum lengthens how long the entry is considered current; it never
causes an expired entry to be returned. The local worker maps its configured
bounds onto exactly these fields
([../crates/network-dns/src/runtime.rs:132-143](../crates/network-dns/src/runtime.rs#L132)).

**Conclusion for CAC-02.** There is no maintained public `Resolver`
stale-return/refresh API at this pin, and no custom cache, expiry scheduler or
background revalidation exists locally. `Missing` is the honest status; the
"expired entry served at a configured short TTL during refresh" acceptance
cannot be met by configuration alone.

## 2. UP-06: ordering/concurrency knobs that already exist

The maintained library does expose real upstream selection knobs, and the
current default already performs latency weighting. `ResolverOpts` carries
`server_ordering_strategy` and `num_concurrent_reqs`
(`config.rs` [#576-597](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/config.rs.html#576-597));
`num_concurrent_reqs` defaults to `2`, with `0`/`1` meaning serial requests
([#717-719](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/config.rs.html#717-719)).
`ServerOrderingStrategy` has three variants and is `#[non_exhaustive]`:
`QueryStatistics` (default, order from collected query statistics, may vary),
`UserProvidedOrder` (fixed order) and `RoundRobin` (rotating order for even use)
(`config.rs` — `ServerOrderingStrategy`
[#756-771](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/config.rs.html#756-771);
default assignment [#686](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/config.rs.html#686)).

Actual pool behavior (`name_server_pool.rs` — `PoolState::try_send`):
`QueryStatistics` calls `sort_servers_by_query_statistics`, which sorts by
`decayed_srtt`; `UserProvidedOrder` leaves order untouched; `RoundRobin` rotates
the server order by an atomic batch-sized increment modulo the pool length
only when the batch is smaller than the pool (batch size is at least one)
[#276-300](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server_pool.rs.html#276-300),
[sort #484-495](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server_pool.rs.html#484-495)).
For non-user orders, `diversify_batch` spreads the leading batch across TLS
providers and address families
[#302-309](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server_pool.rs.html#302-309),
[#498-509](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server_pool.rs.html#498-509).
Up to `max(num_concurrent_reqs, 1)` servers are queried in parallel, and the **first
usable `Ok(response)` wins**; peers still in flight are penalized with
`record_cancelled(winner_rtt)` rather than a full failure
[#336-414](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server_pool.rs.html#336-414).
An end-to-end `timeout` deadline bounds the whole loop
[#318-334](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server_pool.rs.html#318-334).

SRTT penalty and recovery are statistical, not probe-based (`name_server.rs` —
`DecayingSrtt`): the value is an EWMA of successful RTTs (weight `3`), a
transport connection failure adds a `FAILURE_PENALTY` of 150 ms, a cancelled peer
is charged the winner's RTT plus `CANCEL_PENALTY` of 5 ms, and the value is
capped at `MAX_SRTT_MICROS` = 5 s
[#366-435](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server.rs.html#366-435),
[#707-775](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server.rs.html#707-775),
[#833-834](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server.rs.html#833-834)).
Ordering reads a **time-decayed** value (`compute_srtt_factor`, weight `180`);
the library documents this as distributing load and detecting positive network
changes, including a server recovering from failure
[#777-800](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server.rs.html#777-800),
[#837-848](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server.rs.html#837-848).
The per-request retry interval is likewise `1.2 x decayed_srtt`
([name_server_pool.rs #375-379](https://docs.rs/hickory-resolver/0.26.4/src/hickory_resolver/name_server_pool.rs.html#375-379)).

The local worker sets `timeout = 2s`, `attempts = 1`,
`num_concurrent_reqs = 2` and `max_active_requests = 256`, but **never sets
`server_ordering_strategy`**, so the maintained `QueryStatistics` default is in
force today ([../crates/network-dns/src/runtime.rs:39-46,113-147](../crates/network-dns/src/runtime.rs#L39)).
There is no operator-local desired field, no HTTP DTO and no runtime selection
of "parallel / fastest / load-balanced" modes.

**Conclusion for UP-06.** `PartialRuntime` remains correct: timeouts and
concurrency are served, but no operator-selectable mode exists. The source seam
(the three public enum variants plus `num_concurrent_reqs`) could later carry a
*narrowly named strategy configuration*. It must not be described as strict
"fastest" selection or as active health probes: `QueryStatistics` is latency-
weighted SRTT ordering with failure penalties and read-time decay, and
`RoundRobin` is rotation, not a health-aware load balancer.

## 3. Invariants this assessment preserves

- One Catalog/Resolver pipeline only: the worker builds one `Catalog` and the
  same configured `ResolverOpts` value for plaintext and encrypted forwarders
  ([runtime.rs:111-147,238-239](../crates/network-dns/src/runtime.rs#L111)).
- One configured response-count cache budget, deterministically partitioned
  among root/route pools, with a single `CacheControl` clear handle over every
  actual resolver; in-flight lookups may repopulate after clear. Eviction remains eventual, not an instantaneous byte bound
  ([runtime.rs:149-155](../crates/network-dns/src/runtime.rs#L149),
  [upstream.rs:42-79](../crates/network-dns/src/upstream.rs#L42)).
- Existing TLS validation and certificate custody are untouched; no blanket
  verification skip or raw-request/cache bypass is proposed.
- Explicit fallback provenance restriction is unchanged: the maintained pool
  can report one aggregate `Timeout` after trying several peers, so returned
  errors cannot prove which peer failed authentication. The allowlist stays
  narrow and only a plaintext primary may use it; encrypted-primary fallback
  stays unsupported
  ([upstream.rs:154-178](../crates/network-dns/src/upstream.rs#L154)).
- No new dependency, custom resolver, custom cache or background refresh task
  is introduced by this document.

## 4. What acceptance would require later

A future runtime selection option should only be accepted with all of the
following, none of which is claimed here:

1. An explicit operator-local desired-config field carried through the existing
   durable bundle and worker apply path, defaulting to today's `QueryStatistics`
   behavior so reloads cannot silently change ordering. Map only supported
   public `ServerOrderingStrategy` variants and `num_concurrent_reqs` bounds;
   reject unknown values.
2. No change to the single Catalog/Resolver pipeline, the shared configured
   cache budget and clear handle, TLS validation, or the explicit fallback
   provenance restriction. No raw-request injection, per-subnet resolver
   proliferation, replacement cache or custom scheduler.
3. Startup/reload validation and the existing self-loop guards covering every
   pool; row status changes only after independent source review, never from
   library existence alone.
4. Real wire tests, not source-reading tests: several upstreams with controlled
   latency and one failing, observed over real UDP/TCP (and verified encrypted
   where supported), showing each narrowly named strategy's actual effect,
   first-success cancellation, decayed-SRTT reordering and later recovery,
   terminal negatives/REFUSED with no implicit fallback, encryption failure
   failing closed, and cache clear repopulating only from new queries. The
   catalog's "recovers after health returns" wording must be demonstrated as
   this library's decayed-SRTT behavior, not asserted as an active probe or a
   strict fastest guarantee.

No such option, tests or status change are part of this assessment.
