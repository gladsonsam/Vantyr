//! Canonical HTTP rule validation, independent of observation/export privacy.
//!
//! Management accepts canonical bytes or rejects the whole candidate. This
//! module never rewrites a published policy, parses request bodies, or applies
//! export secret-marker restrictions to a rule (for example `/oauth/token`).
//! URL parsing and percent decoding use the maintained shared dependencies.

pub const MAX_HTTP_RULE_PATH_BYTES: usize = 2048;
pub const MAX_HTTP_RULE_HOST_BYTES: usize = 253;

pub fn validate_canonical_http_host(host: &str) -> Result<(), &'static str> {
    if host.is_empty()
        || host.len() > MAX_HTTP_RULE_HOST_BYTES
        || !host.is_ascii()
        || host.bytes().any(|b| b.is_ascii_uppercase())
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err("HTTP rule host must be a canonical ASCII domain name");
    }
    let parsed = url::Host::parse(host).map_err(|_| "HTTP rule host is invalid")?;
    if parsed.to_string() != host {
        return Err("HTTP rule host must already be canonical");
    }
    Ok(())
}

/// Validate a canonical encoded path without decoding/normalizing its meaning.
/// Encoded unreserved aliases, dot segments and ambiguous encoded delimiters
/// must be rejected before a policy is hashed or persisted. Consumers compare
/// these exact bytes against their maintained request URI canonicalizer.
pub fn validate_canonical_http_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty()
        || path.len() > MAX_HTTP_RULE_PATH_BYTES
        || !path.starts_with('/')
        || path.starts_with("//")
        || !path.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'/' | b'-'
                        | b'.'
                        | b'_'
                        | b'~'
                        | b'!'
                        | b'$'
                        | b'&'
                        | b'\''
                        | b'('
                        | b')'
                        | b'*'
                        | b'+'
                        | b','
                        | b';'
                        | b'='
                        | b':'
                        | b'@'
                        | b'%'
                )
        })
    {
        return Err("HTTP rule path must be a bounded canonical encoded path");
    }
    let bytes = path.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            index += 1;
            continue;
        }
        let Some(escape) = bytes.get(index..index + 3) else {
            return Err("HTTP rule path has an incomplete escape");
        };
        if !escape[1..]
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(*b, b'A'..=b'F'))
        {
            return Err("HTTP rule path escapes must use canonical uppercase hex");
        }
        let decoded = urlencoding::decode_binary(escape);
        let byte = decoded[0];
        if byte.is_ascii_control()
            || byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.' | b'_' | b'~' | b'/' | b'\\' | b'?' | b'#' | b'%'
            )
        {
            return Err("HTTP rule path has an ambiguous or noncanonical escape");
        }
        index += 3;
    }
    let parsed = url::Url::parse(&format!("http://policy.invalid{path}"))
        .map_err(|_| "HTTP rule path is invalid")?;
    if parsed.path() != path || parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("HTTP rule path must already be canonical without query or fragment");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_rules_include_sensitive_names_without_export_restrictions() {
        for path in [
            "/",
            "/feed",
            "/feed/",
            "/oauth/token",
            "/password/reset",
            "/a//b",
            "/name%20with%20space",
            "/x%3Ay",
            "/caf%C3%A9",
        ] {
            assert_eq!(validate_canonical_http_path(path), Ok(()), "{path}");
        }
        assert!(validate_canonical_http_host("example.test").is_ok());
    }
    #[test]
    fn aliases_delimiters_dot_segments_and_unsupported_bytes_are_rejected() {
        for path in [
            "",
            "//other/path",
            "https://other.test/path",
            "/?token=secret",
            "/#fragment",
            "/a/./b",
            "/a/../b",
            "/a/%2E%2E/b",
            "/a%2Fb",
            "/a%5Cb",
            "/a%3Fb",
            "/a%23b",
            "/a%25b",
            "/%61",
            "/%7E",
            "/x%3ay",
            "/%00",
            "/%7F",
            "/%",
            "/%A",
            "/%GG",
            "/a b",
            "/a\\b",
            "/rawé",
            "/[x]",
        ] {
            assert!(validate_canonical_http_path(path).is_err(), "{path}");
        }
    }
    #[test]
    fn path_and_host_boundaries_and_canonical_host_identity_are_exact() {
        assert!(validate_canonical_http_path(&format!("/{}", "a".repeat(2047))).is_ok());
        assert!(validate_canonical_http_path(&format!("/{}", "a".repeat(2048))).is_err());
        for host in [
            "",
            "EXAMPLE.test",
            "example.test.",
            "-x.test",
            "a..test",
            "user@host.test",
            "x.test:443",
            "a/b",
            "[::1]",
            "0x7f000001",
            "127.1",
            "é.test",
        ] {
            assert!(validate_canonical_http_host(host).is_err(), "{host}");
        }
        assert!(validate_canonical_http_host(&format!("{}.test", "a".repeat(64))).is_err());
    }
}
