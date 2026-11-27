# vantyr-network-block-page

A small, domain-shared content policy for optional operator-supplied block-page
HTML. It owns two operations over one closed sanitizer policy:

- `canonicalize(source)` on the server write side turns untrusted text into a
  canonical fixed point.
- `validate_canonical(stored)` on the worker read side checks already-stored
  text by re-running the same policy in memory and requiring exact byte
  equality. It never writes, normalizes, repairs or returns a replacement.

The crate renders no page, contains no default page body and reads no request
data. The trusted shell, response headers and page bytes belong to the listener
that will consume this crate later.

## Policy

- Source and canonical output are each capped at 4096 UTF-8 bytes. The source
  cap is checked before parsing; escaped expansion is counted against the
  output cap.
- Empty or whitespace-only input and canonical output are rejected. This is
  a nonempty-snippet check, not a visible-text or semantic-content detector;
  punctuation, emoji and entity spellings remain valid content.
- A closed allowlist keeps ordinary structural and emphasis tags only
  (headings, paragraphs, lists, section/div, strong/em, code/pre and similar).
  Attributes are entirely absent: no `style`, `class`, `id`, `data-*`, `lang`,
  `title`, URL or `on*` handler.
- Scripts, styles, SVG, MathML, forms and controls, iframes, embeds, objects,
  base/link/meta, templates, noscript and portal are removed with their
  contents. No URL scheme or relative URL is permitted, so output contains no
  links, images or external resource references.
- Cleaning runs twice and the two outputs must be byte identical. A mismatch
  is rejected, not looped or silently repaired.

Errors are fixed categories with static messages. No source text, parse detail
or upstream error is carried in them.

## Dependencies

The only direct dependency is `ammonia 4.2.5` (MIT OR Apache-2.0), pinned to a
version that includes the published RUSTSEC-2026-0533, CSS URL and SVG fixes.
Parsing stays in maintained upstream crates; no HTML or CSS parser is
translated or vendored here. There is no DNS, tokio, hyper, sqlx or web
framework dependency.

Resolved transitive graph from ammonia's normal dependency edge (17 new external
packages; every existing lock entry kept its version and checksum):

| Crate | License | Note |
|---|---|---|
| `html5ever 0.40.1`, `markup5ever 0.40.0`, `tendril 0.5.1` | MIT OR Apache-2.0 | Maintained Servo HTML parser stack. |
| `cssparser 0.38.0` | MPL-2.0, file-level copyleft | Mandatory through ammonia even though this policy allows no style attributes. |
| `dtoa-short 0.3.5` | MPL-2.0, file-level copyleft | Numeric formatting inside `cssparser`. File-level scope only; neither MPL crate changes this crate's MIT license or creates a new approval flow. |
| `web_atoms 0.3.0`, `string_cache 0.11.0`, `string_cache_codegen 0.11.2` | MIT OR Apache-2.0 | Atom table used by `markup5ever`. |
| `phf 0.14.0`, `phf_shared 0.14.0`, `phf_generator 0.14.0`, `phf_codegen 0.14.0` | MIT | Required by `web_atoms` / `string_cache` at `^0.14`. The pre-existing `phf` and `phf_shared` 0.12.1 entries are retained for their existing dependents, so 0.14 is an added parallel version, not an upgrade. |
| `new_debug_unreachable 1.0.6`, `precomputed-hash 0.1.1` | MIT | Small helpers for `string_cache`. |
| `dtoa 1.0.11` | MIT OR Apache-2.0 | Numeric formatting for `cssparser`. |
| `maplit 1.0.2` | MIT/Apache-2.0 | Compile-time macro only; no runtime parser path in this crate. Its upstream activity is old (2019 origin, 2022 push) and is recorded as an evidence gap, not as an approval. |
| `url 2` | MIT OR Apache-2.0 | Already in the workspace lock; used by the upstream sanitizer, but no URL is permitted in output. |

`ammonia 4.2.5` and `markup5ever 0.40` require Rust 1.85. The host toolchain
checked for this slice is `rustc 1.100.0`. No pinned `rust-version` or toolchain
file exists in the workspace.

Active maintenance was a stated adoption requirement and was checked against
primary upstream sources. This is activity and patch evidence at a pinned
version only. No project can guarantee future updates, so the policy and its
behavior tests are kept separate from the dependency to support later
replacement. Exact lock diff, feature unification and focused tests remain an
adoption gate and are not claimed by this document.

## Scope limits

This is a foundation candidate only. No DTO field, server operation, worker
validation call, listener wiring, frontend preset, template ID or page body is
part of it. Custom page acceptance is not claimed, and no browser rendering or
household deployment evidence is implied.
