# DNS backend completion work queue

> Scope update, 2026-11-30: the default product is normal Wi-Fi + DNS + UniFi
> inventory/traffic visibility. See [the accepted roadmap](network-agentless-roadmap.md).
> Earlier portal, RADIUS, trust and inspection milestones below are historical
> or optional advanced work, not prerequisites for the new default flow.

This queue supplements [the capability catalog](network-dns-capabilities.md).
Its starting source is `3770e69c4a9201a30b5312cb4f246054fc0a2792`.
Existing acceptance remains bounded by that catalog's exact evidence. The current batch has bounded runtime evidence below; this is not overall
acceptance or network deployment.
Frontend work is authorized in coordination with the backend owners. No host routing, trust or traffic changes follow.

The delivery objective includes parent-managed network visibility and guided
network provisioning. Feature rows alone cannot establish that outcome. DNS
endpoint readiness, device observations and coverage evidence must compose with
the separate managed inspection and controller-provisioning contracts.

## DNS management UI expansion (2026-12-01)

The [implementation record](network-dns-management-expansion.md) describes the
new managed settings, simple setup screens, bounded diagnostic flow and
household query retention. These are source candidates with local tests, not
an overall AdGuard parity or deployment claim. Standalone DHCP, DNSCrypt,
listener/certificate setup, optimistic stale serving and additional gaps remain
open as listed in that record. Earlier engine assessments below describe their
original seams; the fixed custom ECS implementation adds a typed pre-send
option per resolver instance without sharing cache contexts across subnets.

## Current batch

| Work | State | Ownership and acceptance gate |
|---|---|---|
| Client EDNS response correctness | Runtime-tested candidate | Four unchanged-source characterization tests then six corrected UDP/TCP regressions; unsupported options omitted on valid-query response paths while existing DO/header semantics stay intact; no upstream DO/ECS feature claim |
| Upstream ordering and concurrency | Runtime-tested candidate | Operator-local bounded settings map to maintained public strategies; three serial UDP/TCP tests plus config/controller/management durability regressions. Default statistical ordering has option-mapping evidence only; deterministic statistical-ordering wire tests, parallel cancellation, measured latency recovery and encrypted selection remain open |
| Private reverse-DNS isolation | Bounded runtime acceptance | [Selected contract](network-private-reverse-design.md): intentional default guard, exact registry scope, isolated forwarding, shared budget and operator authority precedence; 426 component tests and 233 affected correction tests passed, with strict lint and fresh review closing the CNAME egress blocker. Ten new regressions comprise nine counted network tests and one static check. Loopback PTR forwarding override remains unsupported by the pinned resolver |

| Managed device-profile assignment and lossless policy carry | Bounded local acceptance | [Write/worker contract](network-managed-device-profile-contract.md): shared engine selection, household-wide map with local worker subsets, omission/null downgrade refusal, inventory/CAS/deletion coupling, strict Config carry and whole-policy equality. Integrated as `8e217025`; three-crate 512 tests, full proxy 165 tests, strict lint, disposable PostgreSQL HTTP evidence (18 + 2 affected cases), and actual old-proxy Config checks (3 CLI checks) passed. Assembled five-crate all-target lint also passed. Managed disable/legacy rollback and authenticated person/exception/HTTP authoring now have bounded server HTTP acceptance (215 assembled cases); dynamic proxy application and the complete setup flow remain required |

## Complete policy snapshot carry

Integrated locally as `3cb1dc65` after fresh independent source review. DNS
preserves complete typed policies and original publication times, rejects
ambiguous map keys and invalid schedule zones, and enforces separate bounded
policy/config envelopes across startup, reload and durable restart. Legacy
unmanaged configuration serialization and size limits remain intact.
Evidence covers 517 unique tests across two runs with overlap, strict all-target
lint, one actual current CLI positive and three actual old-reader checks; this
is not a single full rerun or a live-delivery/complete-product claim. See the
[continuation checkpoint](network-continuation.md) for exact evidence and limits.

## Additional inventory contracts

These rows make newly identified requirements visible without revising existing
acceptance. They require maintained-library seam review before implementation.

| ID | Contract | Current status | Minimum evidence |
|---|---|---|---|
| SUB-08 | SafeSearch provider breadth beyond the current Google/Bing/YouTube catalog | Missing | DuckDuckGo, Ecosia, Pixabay and Yandex each require current official provider contracts, bounded hostname inventories, per-client selection and real query evidence; no invented target |
| UP-10 | Private reverse-DNS isolation and explicit local resolver selection | PartialRuntime: registry guard and isolated local selection accepted; loopback PTR forwarding override unsupported | Counted default upstream sees zero private PTR/SOA/NS traffic; configured private resolver answers; public reverse queries unchanged; durable restart |
| UP-11 | Address latency selection distinct from upstream response ordering | Missing | Controlled returned addresses and connection latencies prove chosen address; bounded probe deadline and denied/private target handling |
| UP-12 | Subdomain-only and unqualified-name routing, parent-side DS selection | Missing | Exact owner versus descendant and DS delegation queries select intended pool without root fallback |
| CAC-14 | DNS64 synthesis and reverse mapping | Missing | Configured prefix validation, A-to-AAAA synthesis and reverse resolution through maintained engine; native AAAA and policy preserved |
| CAC-15 | Byte-bounded response cache and configurable stale age | Missing | Maintained cache memory contract and expiry/refresh tests; response-count bounds do not close this row |
| CAC-16 | Bogus-answer CIDR matching | Bounded assembled acceptance | Exact IPs and CIDRs compile once into immutable family-distinct matchers; 74 selected tests across nine targets and strict all-target lint passed after assembled source review. Typed helpers cover address/hint records in all sections; actual UDP/TCP assertions cover answers. Remote management overlay, old-reader and broader DNS/privacy/coverage evidence remain open |
| CAC-17 | Identical request coalescing | LibraryOnly | Maintained resolver has in-flight deduplication; concurrent real-wire requests must prove bounded origin work, route isolation and failure recovery |
| CAC-18 | EDNS version negotiation before synthetic responses and reserved-flag normalization | Bounded handler acceptance | Assembled source review, all-target compile, 31 selected tests across four targets and strict Clippy; 12 affected wire cases passed separately after test-helper lint corrections. Early BADVERS and normalized handler-built OPT use the maintained encoder. Parser FORMERR/OPT, delegated Catalog DO and capture-failure gaps remain; zero egress refers only to owned fixture counters |
| LST-10 | Designated resolver discovery | Missing | Discovery answers reflect reachable configured listeners, certificates and disabled states |
| OPS-15 | DHCP address assignment and lease-derived names | NeedsPlatformDecision | Resolve network ownership first; no router/lease changes authorized by this queue |
| OPS-16 | Worker self-update and release delivery | NeedsPlatformDecision | Resolve package/update ownership first; no release publication authorized by this queue |
| OPS-17 | Repeatable performance and overload evidence | Missing | Record environment, workload, cache state, throughput, latency distribution, error/drop counts and recovery; no universal speed claim |
| OPS-18 | DNS endpoint readiness for network provisioning | PartialRuntime | The worker retains actual listener binds for self-loop guards; publishing intended reachable endpoints, independent reachability probes and stale-worker handling remain required |
| OPS-19 | Device and network coverage evidence | PartialRuntime | Existing source-IP mapping and worker-reported apply state are weak observations; a scoped device query/canary must correlate with the intended worker and expire without claiming person identity or complete traffic capture |

## Completion order

1. Establish response correctness, privacy boundaries and durable compatibility.
2. Add maintained selection controls, bootstrap and isolated private resolution.
3. Complete client/filter context and backend management contracts in the catalog.
4. Resolve maintained transport/cache seams and explicit platform decisions.
5. Exercise restart/reload/recovery, controlled load and independent acceptance
   for each row. Passing a subset never closes the overall catalog.

Pinned cached-resolver DO injection, subnet-aware response caching and stale
return remain architectural blockers documented in the continuation and cache
assessment. Rejection of unsupported settings is not positive implementation.
The catalog's earlier deployment exclusions remain visible there; OPS-15/16
now separately track the decisions needed to reconsider those boundaries.

## Current batch validation

One affected invocation on base `3770e69c` passed 299 tests, zero failures or
ignored tests: library 104, admission 4, binary smoke 2, cache runtime 14,
controller 8, DNS management 46, EDNS wire 6, encrypted upstream 17, filter
runtime 25, functional 16, generation migration 5, SafeSearch 27, SVCB/HTTPS 8,
upstream routing 14 and upstream selection 3. Strict vantyr-network-dns all-target
clippy passed. This was not a full workspace test run. No frontend, server DB,
host network or controller provisioning validation is included.

The ordering adapter reuses the pinned public API documented in the
[selection assessment](network-cache-health-assessment.md). Maintenance activity
was rechecked on 2026-11-27: the upstream repository was neither archived nor
disabled; latest commit `97336fac` dated 2026-11-26 and stable release v0.26.4
published 2026-11-24. See the [upstream release](https://github.com/hickory-dns/hickory-dns/releases/tag/v0.26.4).
This supports use of the existing dependency seam, not a security-support or
transitive-dependency audit. No dependency or lockfile changed.
