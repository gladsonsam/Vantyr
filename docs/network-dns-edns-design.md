# Client EDNS response correction

Status: four baseline characterization tests and six corrected wire regressions
passed. The affected batch passed 299 tests and strict all-target clippy; final
independent acceptance remains separate.
This does not implement upstream DO configuration, ECS forwarding or validation.

The pinned handler builds allowed, synthetic, denied and error responses using
the request's EDNS object. The maintained Catalog instead constructs a fresh
response EDNS object. Rebuilding its answer with request EDNS reintroduces
request options that the Catalog ignored. The resolver's Query-keyed response
cache cannot establish a subnet-aware answer contract.

The correction should use one small response-metadata adapter around maintained
`Edns` and `MessageResponseBuilder`, keeping serialization in the library:

- No request OPT means no response OPT.
- A response OPT preserves the existing version, flags (including DO) and
  payload header semantics, with the library's minimum of 512 bytes.
- Start with empty options. ECS, private options and unsolicited request-only
  options must not be echoed as if supported.
- The maintained encoder derives extended RCODE from response metadata; request
  extended RCODE is not authoritative.
- Version negotiation and reserved-flag normalization are separate requirements,
  outside this options-only correction. Malformed/non-query handling remains
  library-owned.
- RD/CD/header flags, policy decisions, origin/cache selection, TTL shaping,
  admission and observation semantics remain separately covered regressions.

Protocol basis: [RFC 6891 sections 6.1.2–6.1.4](https://www.rfc-editor.org/rfc/rfc6891.html#section-6.1.2)
requires unknown options to be ignored and defines version/error/reserved-flag
handling. [RFC 3225 section 3](https://www.rfc-editor.org/rfc/rfc3225.html#section-3)
requires DO copying; this is not a validation assertion.
[RFC 7871 section 7.2.1](https://www.rfc-editor.org/rfc/rfc7871.html#section-7.2.1)
describes omission of unsupported ECS; section 7.5 requires complete cache
handling before a forwarding intermediary can relay ECS.

Acceptance needs real UDP/TCP traffic on fresh and cached answers, distinct ECS
inputs against one warm Query cache, DO true/false, no-OPT requests, denial and
error/synthetic paths, and counted upstream requests proving
no client-option forwarding. Characterization must run against unchanged
production source before expectations are changed. Baseline HEAD was
`3770e69c4a9201a30b5312cb4f246054fc0a2792`, test-file SHA256
`2a52de8326b1325d3f68f354a6ccce261d8c31a6093de85ef8223537730f9181`:
four tests passed, zero failures/ignored. This establishes the original echo,
not acceptance of the corrected source.

The corrected six-test target also covers unsolicited origin options, list
rewrite/matched-empty/suppression and ANY-refusal paths, with counted zero
origin egress for synthetic/refused queries. SafeSearch and broader filter
composition regressions ran in the affected batch; no dedicated SafeSearch OPT
assertion or encrypted-client OPT assertion is claimed.
