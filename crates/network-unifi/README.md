# vantyr-network-unifi

Bounded UniFi Network controller adapter: read-only discovery, pure DNS setup
planning, and guarded single-network execution. TLS and hostname verification
stay on, keys are redacted, and sites are explicitly allowlisted.

- `Discovery` (API key) and `session::SessionClient` (username and password) read
  sites, networks, clients and router traffic.
- Plans change only the DNS override fields of one network. A fingerprint detects
  a modified plan; it is not authorization, so the caller keeps reviewed plans in
  trusted storage.
- Apply and rollback read the current settings, refuse changed fields, write once
  and check the result. Unrelated settings are preserved.

The controller has no compare-and-swap. An unrelated external edit between the last
read and the write can be overwritten, and an unacknowledged write is reported as
uncertain, never retried.

```
cargo test -p vantyr-network-unifi --locked
```
