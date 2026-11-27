# vantyr-network-unifi

Bounded UniFi Network controller discovery, pure setup planning and guarded
single-network execution for Vantyr Network. TLS and hostname verification
remain active; keys are redacted and endpoints/sites are explicitly scoped.

The remote executor can PUT a supported update DTO, preserving known unrelated
settings and refusing unsupported shapes. Plans change only DNS override fields
and the documented gateway IPv4 DHCP server `wpadUrl` field. Existing discovery
URLs require exact replacement approval. Switch/unmanaged unsupported branches
remain explicit manual work. Generated PAC content is static and bounded, has
no credentials, and does not prove clients route traffic or trust inspection.

Apply and rollback read fresh identity/detail, reject stale owned fields, write
once, and verify the result. Pre/post reads are not atomic controller CAS;
unacknowledged writes and detected external edits yield uncertain outcomes.
An unrelated external edit between the last read and the full PUT can be
overwritten without detection. Rollback preserves the current unrelated settings
it reads and refuses drift in owned fields. Plan
fingerprints detect integrity changes but are not authorization credentials.

Production parent orchestration, durable key custody, PAC delivery and managed
device trust enrollment remain separate required integrations. No live
controller or host network change has been performed.

Explicit discovery-only configuration permits Info/Sites reads while denying
network/client reads and PUTs until sites are selected. Read-only verification
can inspect an expired trusted plan under current scope, but never restores its
permission to apply. Controller identity and owned-field drift remain checked.

Component validation: 78 tests passed across the library and five integration
targets, including real loopback TLS controller fixtures. The doctest target ran
zero tests; strict all-target clippy and scoped formatting passed. An earlier
fixture compile failure was corrected before the complete passing run. These
checks prove bounded local contracts, not live-controller compatibility, server
orchestration, device trust or whole-network coverage.

```
cargo test -p vantyr-network-unifi --locked
```
