//! Bounded, shared content policy for optional operator-supplied block-page
//! snippets.
//!
//! This crate owns exactly one policy and two callers of it: a server write
//! side that turns untrusted HTML into canonical text, and a worker read side
//! that checks already-stored text without ever rewriting it. It renders no
//! page, owns no default page body, reads no request data and performs no I/O.
//! The trusted shell, response headers and page bytes belong to the listener
//! that will consume this crate later.
//!
//! The policy is closed: a small allowlist of text-bearing tags, no attributes
//! at all (including `style`, `class`, `id` and every `on*` handler), no URL
//! schemes, no relative URLs, no links, images, forms, scripts, media or
//! custom elements, and a hard UTF-8 byte cap both before and after cleaning.
//! The cleaner is applied twice and the two outputs must be byte identical;
//! otherwise the input is rejected rather than silently repaired or looped.
//!
//! HTML parsing and sanitization come from the maintained `ammonia` 4.2.5
//! crate. No HTML or CSS parser is translated or vendored here.

use std::collections::{HashMap, HashSet};
use std::fmt;

/// Hard UTF-8 byte limit for both an untrusted source snippet and its
/// canonical form. Escaped expansion counts against this limit.
pub const MAX_SNIPPET_BYTES: usize = 4 * 1024;

/// Closed allowlist of ordinary text-bearing structural and emphasis tags.
/// Void, media, form, custom and style-bearing tags are deliberately absent.
const ALLOWED_TAGS: &[&str] = &[
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "section",
    "div",
    "article",
    "em",
    "strong",
    "b",
    "i",
    "code",
    "pre",
    "blockquote",
    "span",
];

/// Tags whose element *and contents* are removed. This must stay disjoint
/// from [`ALLOWED_TAGS`] because `ammonia` panics on an intersection.
const CLEAN_CONTENT_TAGS: &[&str] = &[
    "script", "style", "svg", "math", "form", "input", "button", "textarea", "select", "option",
    "iframe", "object", "embed", "base", "link", "meta", "template", "noscript", "portal",
];

/// Canonical, policy-compliant snippet text. The inner string is private so
/// callers cannot construct one without passing [`canonicalize`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalSnippet(String);

impl CanonicalSnippet {
    /// Borrow the canonical text, exactly as it is stored.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Take ownership of the canonical text.
    pub fn into_string(self) -> String {
        self.0
    }
}

/// Fixed categories only. No source text, parse detail or upstream error is
/// carried, logged or rendered, so these values are safe to surface to a
/// caller or an audit trail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnippetError {
    /// Source or canonical output is empty or consists only of whitespace.
    Empty,
    /// Source exceeds [`MAX_SNIPPET_BYTES`] before any parsing.
    SourceTooLarge,
    /// Canonical output exceeds [`MAX_SNIPPET_BYTES`] after escaping.
    CanonicalTooLarge,
    /// The input is not an exact fixed point of the policy.
    NotCanonical,
}

impl fmt::Display for SnippetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            SnippetError::Empty => "snippet is empty",
            SnippetError::SourceTooLarge => "snippet source exceeds the byte limit",
            SnippetError::CanonicalTooLarge => "canonical snippet exceeds the byte limit",
            SnippetError::NotCanonical => "snippet is not the canonical fixed point",
        };
        f.write_str(message)
    }
}

impl std::error::Error for SnippetError {}

/// Build the single closed sanitizer policy used by both callers.
fn policy_builder() -> ammonia::Builder<'static> {
    let mut builder = ammonia::Builder::empty();
    builder
        .add_tags(ALLOWED_TAGS)
        // `empty()` clears only the tag allowlist; every other default must be
        // closed explicitly, including ammonia's default attributes and URL
        // schemes.
        .clean_content_tags(
            CLEAN_CONTENT_TAGS
                .iter()
                .copied()
                .collect::<HashSet<&'static str>>(),
        )
        .generic_attributes(HashSet::new())
        .tag_attributes(HashMap::new())
        .tag_attribute_values(HashMap::new())
        .set_tag_attribute_values(HashMap::new())
        .allowed_classes(HashMap::new())
        .generic_attribute_prefixes(HashSet::new())
        .url_schemes(HashSet::new())
        .url_relative(ammonia::UrlRelative::Deny)
        .link_rel(None)
        .id_prefix(None)
        .strip_comments(true);
    builder
}

/// Sanitize untrusted source text into its canonical fixed point.
///
/// Call this only on the server write side. Byte caps are enforced before
/// parsing and after canonicalization, so escaped expansion cannot smuggle an
/// oversized value through. Cleaning is a two-pass check: if a second pass
/// changes the first output, the input is rejected rather than repaired.
pub fn canonicalize(source: &str) -> Result<CanonicalSnippet, SnippetError> {
    if source.len() > MAX_SNIPPET_BYTES {
        return Err(SnippetError::SourceTooLarge);
    }
    if source.trim().is_empty() {
        return Err(SnippetError::Empty);
    }
    let builder = policy_builder();
    let once = builder.clean(source).to_string();
    if once.len() > MAX_SNIPPET_BYTES {
        return Err(SnippetError::CanonicalTooLarge);
    }
    if once.trim().is_empty() {
        return Err(SnippetError::Empty);
    }
    let twice = builder.clean(&once).to_string();
    if once != twice {
        return Err(SnippetError::NotCanonical);
    }

    Ok(CanonicalSnippet(twice))
}

/// Strictly validate already-stored canonical text.
///
/// Call this on the worker load or commit path. It re-runs the same policy in
/// memory and requires exact byte equality with the stored value. It never
/// writes, normalizes, repairs or returns a replacement: a mismatch is an
/// integrity failure and the stored bytes stay untouched.
pub fn validate_canonical(stored: &str) -> Result<(), SnippetError> {
    let canonical = canonicalize(stored)?;
    if canonical.as_str() == stored {
        Ok(())
    } else {
        Err(SnippetError::NotCanonical)
    }
}

#[cfg(test)]
mod tests {
    use super::{ALLOWED_TAGS, CLEAN_CONTENT_TAGS};

    #[test]
    fn allowlist_and_clean_content_blacklist_are_disjoint() {
        for tag in ALLOWED_TAGS {
            assert!(
                !CLEAN_CONTENT_TAGS.contains(tag),
                "policy sets overlap on {tag}"
            );
        }
    }
}
