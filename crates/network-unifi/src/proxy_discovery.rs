//! Bounded proxy-discovery planning helpers.
//!
//! The official versioned controller schema documents `wpadUrl` only on
//! gateway-managed IPv4 DHCP server configuration. Switch-managed, unmanaged
//! and DHCP-relay networks do not document that field. This module validates an
//! operator-supplied discovery URL and builds fixed proxy auto-configuration
//! content from a small set of explicitly declared endpoints.
//!
//! Nothing here contacts a controller, serves the generated content, installs
//! device trust or proves that any client uses the configuration. Those remain
//! separate administrator responsibilities recorded as explicit dependencies
//! and manual steps by the planner.

use url::{Host, Url};

use crate::error::Error;

/// Documented Web Proxy Auto-Discovery URL field. It exists only on
/// gateway-managed IPv4 DHCP server configuration in the reference schema.
pub const WPAD_PATH: &str = "ipv4Configuration.dhcpConfiguration.wpadUrl";

/// Upper bound for declared proxy endpoints in the fixed content builder.
pub const MAX_PROXY_ENDPOINTS: usize = 4;

/// Upper bound for generated content (4 KiB).
pub const MAX_PAC_BYTES: usize = 4096;

const MAX_PAC_URL_BYTES: usize = 2048;
const MAX_HOST_BYTES: usize = 253;
const MAX_EVIDENCE_BYTES: usize = 512;

/// One explicitly declared proxy endpoint used to build fixed discovery
/// content. `label` is operator metadata only and never appears in the output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyEndpoint {
    pub label: String,
    pub host: String,
    pub port: u16,
}

impl ProxyEndpoint {
    pub fn new(label: impl Into<String>, host: impl Into<String>, port: u16) -> Self {
        Self {
            label: label.into(),
            host: host.into(),
            port,
        }
    }
}

/// Exact, narrow approval to replace one already-present discovery value.
/// Both fields must match the selected network and its current value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WpadReplacementApproval {
    pub network_id: String,
    pub current_value: String,
}

impl WpadReplacementApproval {
    pub fn new(network_id: impl Into<String>, current_value: impl Into<String>) -> Self {
        Self {
            network_id: network_id.into(),
            current_value: current_value.into(),
        }
    }
}

/// Operator-supplied inputs for the proxy-discovery candidate. Readiness
/// fields are bounded observations, not booleans or declarations of coverage.
#[derive(Clone, Debug)]
pub struct ProxySetupInputs {
    /// Must equal the sole network selected in `SetupInputs`.
    pub selected_network_id: String,
    /// Explicit discovery URL advertised through the documented `wpadUrl` field.
    pub pac_url: String,
    /// Declared endpoints used to build the fixed content served at `pac_url`.
    pub proxy_endpoints: Vec<ProxyEndpoint>,
    /// Required only when a different value is already present on that network.
    pub approved_wpad_replacement: Option<WpadReplacementApproval>,
    pub proxy_readiness_evidence: Option<String>,
    pub trust_enrollment_evidence: Option<String>,
    pub client_auth_readiness_evidence: Option<String>,
}

/// Validate the operator-supplied discovery URL with the maintained URL parser.
/// The original string is returned so the planned field value is exactly what
/// the operator supplied and same-value idempotency stays predictable.
pub fn validate_pac_url(raw: &str) -> Result<String, Error> {
    if raw.is_empty() || raw.len() > MAX_PAC_URL_BYTES {
        return Err(Error::InvalidPlan("PAC URL has invalid length".into()));
    }
    if raw.chars().any(|c| c.is_control() || c == '"' || c == '\\') {
        return Err(Error::InvalidPlan(
            "PAC URL contains disallowed characters".into(),
        ));
    }
    let parsed = Url::parse(raw)
        .map_err(|_| Error::InvalidPlan("PAC URL is not a valid absolute URL".into()))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(Error::InvalidPlan(
            "PAC URL scheme must be http or https".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::InvalidPlan(
            "PAC URL must not contain userinfo".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(Error::InvalidPlan(
            "PAC URL must not contain a query or fragment".into(),
        ));
    }
    match parsed.host() {
        Some(Host::Domain(domain)) if !domain.is_empty() => {}
        Some(Host::Ipv4(_)) | Some(Host::Ipv6(_)) => {}
        _ => {
            return Err(Error::InvalidPlan(
                "PAC URL must have a non-empty host".into(),
            ));
        }
    }
    if parsed.port() == Some(0) {
        return Err(Error::InvalidPlan("PAC URL port 0 is not valid".into()));
    }
    Ok(raw.to_owned())
}

/// Render one endpoint as a single `PROXY host:port` entry using the maintained
/// host parser. No scheme, path, userinfo or free-form script text is emitted.
fn render_endpoint(endpoint: &ProxyEndpoint) -> Result<String, Error> {
    let host = endpoint.host.trim();
    if host.is_empty() || host.len() > MAX_HOST_BYTES {
        return Err(Error::InvalidPlan(
            "proxy endpoint host has invalid length".into(),
        ));
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
    {
        return Err(Error::InvalidPlan(
            "proxy endpoint host contains disallowed characters".into(),
        ));
    }
    // Bracket a bare IPv6 literal so the maintained host parser recognises it.
    let candidate = if host.starts_with('[') || !host.contains(':') {
        host.to_owned()
    } else {
        format!("[{host}]")
    };
    let parsed = Host::parse(&candidate)
        .map_err(|_| Error::InvalidPlan("proxy endpoint host is not a valid host".into()))?;
    if endpoint.port == 0 {
        return Err(Error::InvalidPlan(
            "proxy endpoint port 0 is not valid".into(),
        ));
    }
    let rendered = match parsed {
        Host::Ipv6(ip) => format!("[{ip}]"),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Domain(domain) => domain,
    };
    Ok(format!("PROXY {rendered}:{}", endpoint.port))
}

/// Build fixed proxy auto-configuration content. The result is deterministic,
/// bounded and returns only `PROXY` entries: no `DIRECT` fallback, no dynamic
/// evaluation, no host logging and no credential, token or private key.
pub fn generate_pac(endpoints: &[ProxyEndpoint]) -> Result<String, Error> {
    if endpoints.is_empty() {
        return Err(Error::InvalidPlan(
            "at least one proxy endpoint is required".into(),
        ));
    }
    if endpoints.len() > MAX_PROXY_ENDPOINTS {
        return Err(Error::InvalidPlan(
            "more than four proxy endpoints were declared".into(),
        ));
    }
    let mut entries = Vec::with_capacity(endpoints.len());
    for endpoint in endpoints {
        entries.push(render_endpoint(endpoint)?);
    }
    let directive = entries.join("; ");
    let content =
        format!("function FindProxyForURL(url, host) {{\n  return \"{directive}\";\n}}\n");
    if content.len() > MAX_PAC_BYTES {
        return Err(Error::InvalidPlan(
            "generated content exceeds the bounded size".into(),
        ));
    }
    Ok(content)
}

/// A bounded operator-supplied observation. An absent, empty or whitespace-only
/// value is not evidence and never satisfies a readiness dependency.
pub(crate) fn evidence_present(label: &str, value: Option<&str>) -> Result<bool, Error> {
    let Some(value) = value else {
        return Ok(false);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    if trimmed.len() > MAX_EVIDENCE_BYTES {
        return Err(Error::InvalidPlan(format!(
            "{label} evidence exceeds the bounded length"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::InvalidPlan(format!(
            "{label} evidence contains control characters"
        )));
    }
    Ok(true)
}

/// Honest dependency wording: operator observations are recorded explicitly and
/// are never presented as controller-verified coverage.
pub(crate) fn evidence_text(label: &str, value: Option<&str>) -> String {
    match value {
        Some(value) if !value.trim().is_empty() => format!(
            "operator-supplied {label} observation: {value}; this is not controller-verified coverage"
        ),
        _ => format!(
            "no explicit {label} evidence was supplied; controller discovery cannot prove coverage"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_content_has_only_proxy_entries() {
        let content = generate_pac(&[
            ProxyEndpoint::new("p1", "10.0.0.10", 8080),
            ProxyEndpoint::new("p2", "proxy.example.com", 3128),
        ])
        .unwrap();
        assert_eq!(
            content,
            "function FindProxyForURL(url, host) {\n  return \"PROXY 10.0.0.10:8080; PROXY proxy.example.com:3128\";\n}\n"
        );
        assert!(!content.contains("DIRECT"));
        assert!(content.len() <= MAX_PAC_BYTES);
    }

    #[test]
    fn bare_ipv6_literal_is_bracketed() {
        let content = generate_pac(&[ProxyEndpoint::new("p1", "fd00::10", 8080)]).unwrap();
        assert!(content.contains("PROXY [fd00::10]:8080"));
    }
}
