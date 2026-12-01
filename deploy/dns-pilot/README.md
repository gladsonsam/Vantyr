# Vantyr DNS pilot (source only)

A minimal, standalone parental-resolver package built from the **existing**
`vantyr-dns` CLI seams. This directory contains four source files only. No image
was built, loaded or published and nothing was deployed; the deployed server
(backend `ff60`, frontend `444`) and host DNS/DHCP/dnsmasq/PXE/router settings
are untouched. There is no CA, proxy, agent, control server or OPS prerequisite
and no optional canary gate to clear first.

Files: `Dockerfile` (runtime-only image), `compose.yaml`, `config.example.json`,
this README.

## Read before piloting: two open items

1. **In-container wildcard bind needs two distinct opt-ins; one loop-guard
   blocker remains (do not patch the guard).** `BindConfig` has a separate
   `allow_wildcard` (default `false`), distinct from `allow_non_loopback`. The
   validation in `crates/network-dns/src/config.rs` rejects a non-loopback bind
   unless `bind.allow_non_loopback = true`, and rejects an unspecified/wildcard
   bind unless `bind.allow_wildcard = true` as well — **both** are required.
   Public addresses, privileged ports, loopback defaults and the self-forward
   guard are unchanged. As shipped, `config.example.json` binds `0.0.0.0:15353`
   **inside the container only**, so Docker's published-port DNAT/proxy reaches
   it over the ordinary project-default bridge; there is no fixed IPAM, static
   IP or host network. The host publish in `compose.yaml` is one explicit LAN
   address (`DNS_PILOT_HOST_IP`, required; choose your interface address) for UDP and TCP 53 to
   container port 15353 — never `0.0.0.0`, `::` or empty on the host. Binding
   permission is not client access: source-IP device/admission mapping is
   unchanged.

   **Closed explicitly:** the host publish advertises one endpoint,
   `DNS_PILOT_HOST_IP:53` (operator-supplied), into container port
   15353. That host address is not a local interface address inside the
   container, so interface discovery cannot find it. `config.example.json`
   therefore carries `"additional_self_endpoints": ["10.77.0.53:53"]`: an
   operator-local, exact `IP:port` self-endpoint denylist enforced by the same
   self-loop guard across plaintext upstreams, encrypted bootstraps, routes,
   fallbacks and private reverse targets. Update that list whenever
   `DNS_PILOT_HOST_IP` changes; nothing is guessed or inferred from Docker/NAT.

   **Closed with the maintained `if-addrs` dependency:** with a wildcard bind
   the literal configured address alone cannot see a self-forward aimed at a
   *concrete local address on the same listening port*. `vantyr-network-dns` now
   declares the exact pinned `if-addrs = "=0.15.0"` (already resolved in the
   shared lock), and for opted-in wildcard listeners only it treats every
   discovered local interface as a self endpoint at the actual listening port.
   Family is matched pairwise (IPv4-mapped forms fold to IPv4) and a remote
   address on the same port is still allowed; there is no blanket equal-port
   rejection. Local-interface discovery failure rejects config validation,
   startup and reload outright, with no literal-only fallback, and a failed
   reload leaves the active snapshot serving. The host-published endpoint is
   still not visible from inside the container, so keep
   `additional_self_endpoints` in sync with `DNS_PILOT_HOST_IP`. The guard's
   matching semantics were not relaxed.
2. **Upstream placeholder fails validation on purpose.** `config.example.json`
   carries `"REPLACE_WITH_OPERATOR_UPSTREAM_IP:PORT"`, which is not an IP:port
   literal. `--check-config` must fail until an operator replaces it. There is
   no silent public resolver, encrypted upstream, secondary, fallback group or
   route, and no system-resolver fallback.

The runtime base pin **is** established from local maintained source:
`gcr.io/distroless/cc-debian12@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f`,
the exact pin in `tests/network-lab/Dockerfile.vantyr:36`. Treat it as a pin to
re-verify when updated; never float it to a tag.

## Operator decisions before the pilot

- **Upstream (required):** replace the placeholder with one real `IP:port`
  literal that the operator controls. Keep `upstreams` as the only pool; do not
  add `encrypted_upstreams`, `upstream_fallback` or `upstream_routes` without a
  separate decision.
- **Profile and deny list:** `parental_default` is an explicit operator policy
  choice for normal browsing. Its `allow`/`any` rule is what opens names under
  the unchanged fail-closed engine (household `default_effect: Deny` is set in
  code, not config); within a profile a matching deny always wins. Replace the
  two `*.example` deny suffixes with the operator's real categories. `baseline`
  stays empty. No person, app or current-user identity is inferred.
- **Policy age:** `stale_after_secs: 86400` is an operator choice. `policy_published_at`
  is omitted, so the worker stamps the time at bootstrap/reload and persists it
  in the one durable state file; a restart never refreshes it. Once the policy
  is older than the bound, new allows are refused (fail closed) while denies
  keep applying. Pinning a publication time is an explicit operator option.
- **Identity and address:** set `household_id`, `DNS_PILOT_WORKER_ID`, and
  `DNS_PILOT_HOST_IP` (required; choose your interface address) to the intended values; confirm
  host port 53/udp+tcp is actually free on that LAN address. The host IP must
  be one explicit address — never `0.0.0.0`, `::` or empty. No alternate LAN
  address (including the operator's pending-confirmation rollback candidate)
  is configured or used as a fallback here. Keep `additional_self_endpoints`
  in sync with `DNS_PILOT_HOST_IP`: the shipped `10.77.0.53:53` value only
  excludes the default published endpoint.

## Validate the config (no listener, no bind)

Copy `config.example.json` to `config.json`, fill the decisions above, then:

```
docker compose -f deploy/dns-pilot/compose.yaml run --rm --no-deps --network none \
  dns-pilot --check-config /etc/vantyr-dns/config.json
```

`--check-config` parses and validates only; it binds nothing. With the shipped
placeholder it exits non-zero with an "upstream ... must be an IP:port literal"
error — that is the intended fail-closed result.

## Build the image artifact off-box (instructions only; not executed here)

The VM has no Rust cache or toolchain. On an off-box builder at this source
checkpoint:

```
cargo build --release --locked -p vantyr-network-dns --bin vantyr-dns
# Stage ONLY this Dockerfile and the built binary in a clean context dir:
docker build -f Dockerfile -t vantyr-dns-pilot:local \
  --build-arg VANTYR_DNS_BINARY=vantyr-dns .
docker save -o vantyr-dns-pilot.local.tar vantyr-dns-pilot:local
```

Copy the tar to the VM and `docker load -i vantyr-dns-pilot.local.tar`. The
image contains only the pinned runtime base and the prebuilt binary; no build
runs on the VM. Do not publish to any registry as part of this pilot.

## State ownership

The container runs as numeric UID/GID `10001` on a read-only rootfs. Prepare the
host directories once, next to `compose.yaml`:

```
mkdir -p deploy/dns-pilot/state
chmod 0700 deploy/dns-pilot/state
chown 10001:10001 deploy/dns-pilot/state
chmod 0444 deploy/dns-pilot/config.json
```

`config.json` is mounted `:ro`; `state/` is the only writable mount. The worker
writes its one durable bundle as an owner-private `0600` regular file via the
existing atomic same-directory store. Keep the same `household_id` and worker
ID across restarts — a foreign or corrupt bundle fails closed before any bind;
it never silently falls back to the config.

## Start, logs, status, reload, restart, update, rollback

```
docker compose -f deploy/dns-pilot/compose.yaml up -d
docker compose -f deploy/dns-pilot/compose.yaml logs -f --tail=100 dns-pilot
docker compose -f deploy/dns-pilot/compose.yaml exec -T dns-pilot \
  /vantyr-dns --state-status --state /var/lib/vantyr-dns/state.json --worker dns-pilot-01
```

There is no log-level flag: startup, reload, outage and shutdown lines go to
stderr, captured by the bounded `json-file` driver. `SIGHUP` re-reads
`--config` and applies one validated, higher-revision config; bind/port changes
require a full restart:

```
docker compose -f deploy/dns-pilot/compose.yaml kill -s HUP dns-pilot
docker compose -f deploy/dns-pilot/compose.yaml restart dns-pilot
```

To update, load a new artifact and set `DNS_PILOT_IMAGE=<new tag>` before
`docker compose ... up -d dns-pilot`. Manual rollback is an operator action:
point `DNS_PILOT_IMAGE` back at the last known tag and `up -d` again; do not
delete the state file. Rolling back *policy* means writing a new config with a
**higher** `policy_revision` carrying the earlier content (a lower or equal
revision is rejected), then `SIGHUP`. A controller or upstream outage leaves
the last-known-good bundle serving; there is no controller configured here and
no fallback to a public resolver.

## Honest limits

- Device matching by source IP/CIDR is a **weak, unverified association**.
  Behind NAT several people can share one source IP. This package makes no
  person, device identity, current-user, enforcement or coverage inference.
  `devices` is empty, so every client gets `parental_default`; adding source IPs
  later is operator-supplied mapping, not verified identity.
- Upstream outage: allowed names that need recursion fail; local deny decisions
  still come from the in-memory snapshot. No secondary, fallback or canary
  gate is configured or claimed.
- No `--controller`, `--poll`, `--subscriptions`, `--dns-management` or
  `--dns-events` flag is used, so there is no control-plane traffic and no
  CA/credential requirement. `SIGUSR1` (certificate rotation) is unused.
- The full DNS product goal is preserved in the underlying binary; this pilot
  is a source package only and does not change any DNS/DHCP/router configuration.

All addresses in this guide are fictional examples. Set `DNS_PILOT_HOST_IP`
explicitly and update `additional_self_endpoints` to match before starting.
