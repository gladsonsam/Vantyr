//! Strict request DTOs and pure validators for the saved controller API.
//!
//! This module owns no auth, custody, routing, migration or database work. The
//! parent wires household grants, credential sealing, revisions and routes;
//! this file only turns untrusted input into bounded, validated values.
//!
//! Request shapes deny unknown fields, and every validation error is a fixed
//! string. No submitted label, URL, key, site id or PEM is echoed back.
//!
//! Plan creation input is deliberately absent. The parent owns the readiness
//! and selected-network proof contracts; accepting a caller-constructed
//! `SetupPlan` would let a caller assert its own readiness.

use reqwest::Certificate;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use uuid::Uuid;
use vantyr_network_unifi::config::validate_resource_id;
use vantyr_network_unifi::{ApiKey, ControllerConfig};

use crate::error::{ApiError, ApiResult};

pub(crate) const MAX_LABEL_CHARS: usize = 128;
pub(crate) const MAX_BASE_URL_BYTES: usize = 2048;
pub(crate) const MAX_API_KEY_BYTES: usize = 4096;
pub(crate) const MAX_SITE_ALLOWLIST_ENTRIES: usize = 64;
pub(crate) const MAX_CA_PEM_BYTES: usize = 65_536;
/// The listing cap matches the per-household stored-connection count cap.
pub(crate) const MAX_LIST_LIMIT: u32 = 32;

fn default_auth_kind() -> String {
    "api_key".into()
}
// The NUL also makes a misclassified session payload invalid as an HTTP header.
// Previous API-key-only readers therefore fail before sending it on the wire.
const SESSION_PREFIX: &str = "vantyr-unifi-session-v1\0";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginMaterial {
    username: String,
    password: String,
}

fn credential_material(
    kind: &str,
    key: Option<String>,
    username: Option<String>,
    password: Option<String>,
) -> ApiResult<TransientSecret> {
    let value = match (kind, key, username, password) {
        ("api_key", Some(key), None, None) => {
            validate_api_key(&key)?;
            key
        }
        ("session", None, Some(username), Some(password)) => {
            if username.is_empty()
                || username.len() > 128
                || username.chars().any(char::is_control)
                || password.is_empty()
                || password.len() > 1024
                || password.chars().any(char::is_control)
            {
                return Err(ApiError::bad_request("Router login has invalid bounds"));
            }
            let body = serde_json::to_string(&LoginMaterial { username, password })
                .map_err(|_| ApiError::bad_request("Invalid router login"))?;
            format!("{SESSION_PREFIX}{body}")
        }
        _ => {
            return Err(ApiError::bad_request(
                "Use either an API key or a username and password",
            ))
        }
    };
    if value.len() > super::controller_custody::MAX_SECRET_BYTES {
        return Err(ApiError::bad_request(
            "Router credential exceeds the size limit",
        ));
    }
    Ok(TransientSecret::new(value))
}

pub(super) fn session_config(
    base: &str,
    payload: &str,
    sites: Vec<String>,
    allow_hostname: bool,
    ca: Option<&str>,
    connect_ip: Option<IpAddr>,
) -> ApiResult<vantyr_network_unifi::session::SessionConfig> {
    let material = payload
        .strip_prefix(SESSION_PREFIX)
        .ok_or_else(|| ApiError::bad_request("Stored router login is invalid"))?;
    let login: LoginMaterial = serde_json::from_str(material)
        .map_err(|_| ApiError::bad_request("Stored router login is invalid"))?;
    let mut config = vantyr_network_unifi::session::SessionConfig::new(
        base,
        login.username,
        login.password,
        sites,
        allow_hostname,
    )
    .map_err(|_| ApiError::bad_request("Router session configuration is invalid"))?;
    if let Some(ca) = ca {
        config = config.with_trusted_ca_pem(ca.into());
    }
    if let Some(ip) = connect_ip {
        config = config
            .with_connect_ip(ip)
            .map_err(|_| ApiError::bad_request("Invalid router address mapping"))?;
    }
    Ok(config)
}

// ─── Request bodies ───────────────────────────────────────────────────────────

/// Saved-connection creation input.
///
/// Deliberately neither `Debug`, `Serialize` nor `Clone`: a derive would make
/// accidental logging or response echoing of the plaintext API key compile.
/// `allow_hostname` is an explicit operator opt-in and is persisted as-is by
/// the parent; it is never inferred from the URL by this module.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateConnectionBody {
    #[serde(default = "default_auth_kind")]
    pub auth_kind: String,
    #[serde(default)]
    pub connect_ip: Option<IpAddr>,
    pub label: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub site_allowlist: Vec<String>,
    #[serde(default)]
    pub trusted_ca_pem: Option<String>,
    #[serde(default)]
    pub allow_hostname: bool,
}

/// Idempotency and plan binding for an operation. There is no plan body here:
/// plans are server-built only.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationRequest {
    pub plan_id: Uuid,
    pub request_id: Uuid,
}

/// Bounded cursor for ciphertext-free connection listings.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionQuery {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub offset: Option<u32>,
}

/// Credential rotation input. No `Debug`, `Serialize` or `Clone`, as above.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceCredentialBody {
    pub expected_revision: i64,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectSitesBody {
    pub expected_revision: i64,
    pub site_ids: Vec<String>,
}
pub(crate) fn validate_site_selection(body: &SelectSitesBody) -> ApiResult<()> {
    if body.expected_revision <= 0 {
        return Err(ApiError::bad_request("expected_revision must be positive"));
    }
    validate_site_allowlist(&body.site_ids)
}

// ─── Transient plaintext ──────────────────────────────────────────────────────

/// Plaintext key material that lives only for the duration of a validated
/// command. No `Debug`, `Serialize` or `Clone`. `Drop` performs a best-effort
/// clear; this makes no claim of compiler-guaranteed zeroization.
pub(crate) struct TransientSecret(Vec<u8>);

impl TransientSecret {
    pub(crate) fn new(value: String) -> Self {
        Self(value.into_bytes())
    }

    pub(crate) fn expose(&self) -> &str {
        // The bytes always originate from a Rust `String`, so this is infallible.
        std::str::from_utf8(&self.0).expect("transient secret is valid UTF-8")
    }
}

impl Drop for TransientSecret {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

// ─── Validated shapes ─────────────────────────────────────────────────────────

/// Bounded, validated saved-connection values. The sealed field prevents
/// construction outside this module, so these values can only come from the
/// validator. No `Debug`, `Serialize` or `Clone`.
pub(crate) struct ValidatedConnection {
    pub(crate) connect_ip: Option<IpAddr>,
    pub(crate) label: String,
    pub(crate) base_url: String,
    pub(crate) site_allowlist: Vec<String>,
    pub(crate) trusted_ca_pem: Option<String>,
    pub(crate) allow_hostname: bool,
    pub(crate) material: TransientSecret,
    pub(crate) auth_kind: String,
    #[allow(dead_code)]
    _sealed: (),
}

impl ValidatedConnection {
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(crate) fn site_allowlist(&self) -> &[String] {
        &self.site_allowlist
    }

    pub(crate) fn trusted_ca_pem(&self) -> Option<&str> {
        self.trusted_ca_pem.as_deref()
    }

    /// The operator's explicit opt-in, persisted by the parent.
    pub(crate) fn allow_hostname(&self) -> bool {
        self.allow_hostname
    }

    /// Transient plaintext for the parent's custody sealing step only.
    pub(crate) fn credential_payload(&self) -> &str {
        self.material.expose()
    }

    /// Build the strict adapter config from already-validated values.
    ///
    /// A literal-IP authority uses `from_base_url`; a hostname authority is
    /// accepted only through the explicit `from_base_url_allow_hostname`
    /// constructor. The pinned trusted CA is attached with the maintained
    /// `with_trusted_ca_pem` builder, never by weakening TLS verification.
    pub(crate) fn controller_config(&self) -> ApiResult<ControllerConfig> {
        if self.auth_kind != "api_key" {
            return Err(ApiError::bad_request(
                "This connection uses a session login",
            ));
        }
        let key = ApiKey::new(self.material.expose());
        let config = if self.site_allowlist.is_empty() {
            ControllerConfig::for_discovery(&self.base_url, key, self.allow_hostname)
        } else if self.allow_hostname {
            ControllerConfig::from_base_url_allow_hostname(
                &self.base_url,
                key,
                self.site_allowlist.clone(),
            )
        } else {
            ControllerConfig::from_base_url(&self.base_url, key, self.site_allowlist.clone())
        }
        .map_err(|_| ApiError::bad_request("controller configuration is invalid"))?;

        let config = match self.trusted_ca_pem.as_deref() {
            Some(pem) => config.with_trusted_ca_pem(pem),
            None => config,
        };
        let config = match self.connect_ip {
            Some(ip) => config
                .with_connect_ip(ip)
                .map_err(|_| ApiError::bad_request("Invalid controller address mapping"))?,
            None => config,
        };
        Ok(config)
    }

    pub(crate) fn session_config(&self) -> ApiResult<vantyr_network_unifi::session::SessionConfig> {
        session_config(
            &self.base_url,
            self.material.expose(),
            self.site_allowlist.clone(),
            self.allow_hostname,
            self.trusted_ca_pem.as_deref(),
            self.connect_ip,
        )
    }
}

/// Validated rotation input. No `Debug`, `Serialize` or `Clone`.
pub(crate) struct ValidatedCredential {
    pub(crate) expected_revision: i64,
    pub(crate) material: TransientSecret,
    pub(crate) auth_kind: String,
    #[allow(dead_code)]
    _sealed: (),
}

impl ValidatedCredential {
    pub(crate) fn expected_revision(&self) -> i64 {
        self.expected_revision
    }

    /// Transient plaintext for the parent's custody sealing step only.
    pub(crate) fn credential_payload(&self) -> &str {
        self.material.expose()
    }
}

// ─── Pure validators ──────────────────────────────────────────────────────────

/// Validate and consume a creation body. The plaintext key is moved into the
/// validated value so it is cleared on drop rather than left in the body.
pub(crate) fn validate_create_connection(
    body: CreateConnectionBody,
) -> ApiResult<ValidatedConnection> {
    validate_label(&body.label)?;
    validate_base_url(&body.base_url)?;
    let material =
        credential_material(&body.auth_kind, body.api_key, body.username, body.password)?;
    validate_site_allowlist(&body.site_allowlist)?;
    if let Some(pem) = body.trusted_ca_pem.as_deref() {
        validate_public_ca_pem(pem)?;
    }

    let validated = ValidatedConnection {
        label: body.label,
        base_url: body.base_url,
        site_allowlist: body.site_allowlist,
        trusted_ca_pem: body.trusted_ca_pem,
        allow_hostname: body.allow_hostname,
        material,
        auth_kind: body.auth_kind,
        connect_ip: body.connect_ip,
        _sealed: (),
    };
    // Delegate URL parsing, HTTPS/userinfo/query/fragment/path rules and the
    // hostname policy to the maintained strict config implementation.
    if validated.auth_kind == "api_key" {
        let _ = validated.controller_config()?;
    } else {
        let _ = validated.session_config()?;
    }
    Ok(validated)
}

/// Validate an operation request. Plans remain server-built.
pub(crate) fn validate_operation_request(request: &OperationRequest) -> ApiResult<()> {
    if request.plan_id.is_nil() {
        return Err(ApiError::bad_request("plan_id must not be nil"));
    }
    if request.request_id.is_nil() {
        return Err(ApiError::bad_request("request_id must not be nil"));
    }
    Ok(())
}

/// Return `(limit, offset)` as bounded `i64` values for the storage seam.
pub(crate) fn validate_connection_query(query: &ConnectionQuery) -> ApiResult<(i64, i64)> {
    let limit = query.limit.unwrap_or(MAX_LIST_LIMIT);
    if limit == 0 || limit > MAX_LIST_LIMIT {
        return Err(ApiError::bad_request("limit must be between 1 and 32"));
    }
    let offset = query.offset.unwrap_or(0);
    if offset > MAX_LIST_LIMIT {
        return Err(ApiError::bad_request("offset exceeds the 32-row cap"));
    }
    Ok((i64::from(limit), i64::from(offset)))
}

/// Validate and consume a credential replacement body.
pub(crate) fn validate_replace_credential(
    body: ReplaceCredentialBody,
) -> ApiResult<ValidatedCredential> {
    if body.expected_revision <= 0 {
        return Err(ApiError::bad_request("expected_revision must be positive"));
    }
    let kind = if body.api_key.is_some() {
        "api_key"
    } else {
        "session"
    };
    let material = credential_material(kind, body.api_key, body.username, body.password)?;
    Ok(ValidatedCredential {
        expected_revision: body.expected_revision,
        material,
        auth_kind: kind.into(),
        _sealed: (),
    })
}

fn validate_label(label: &str) -> ApiResult<()> {
    let chars = label.chars().count();
    if !(1..=MAX_LABEL_CHARS).contains(&chars) {
        return Err(ApiError::bad_request("label must be 1 to 128 characters"));
    }
    if label.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "label may not contain control characters",
        ));
    }
    Ok(())
}

fn validate_base_url(base_url: &str) -> ApiResult<()> {
    if base_url.len() > MAX_BASE_URL_BYTES {
        return Err(ApiError::bad_request("base_url exceeds 2048 bytes"));
    }
    Ok(())
}

fn validate_api_key(api_key: &str) -> ApiResult<()> {
    if api_key.is_empty() {
        return Err(ApiError::bad_request("api_key must not be empty"));
    }
    if api_key.len() > MAX_API_KEY_BYTES {
        return Err(ApiError::bad_request("api_key exceeds 4096 bytes"));
    }
    if api_key.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "api_key may not contain control characters",
        ));
    }
    Ok(())
}

fn validate_site_allowlist(sites: &[String]) -> ApiResult<()> {
    if sites.len() > MAX_SITE_ALLOWLIST_ENTRIES {
        return Err(ApiError::bad_request(
            "site_allowlist must contain at most 64 entries",
        ));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(sites.len());
    for site in sites {
        if seen.contains(&site.as_str()) {
            return Err(ApiError::bad_request(
                "site_allowlist contains duplicate entries",
            ));
        }
        seen.push(site.as_str());
        validate_resource_id(site)
            .map_err(|_| ApiError::bad_request("site_allowlist contains an invalid resource id"))?;
    }
    Ok(())
}

/// Validate a public CA certificate using the same pinned PEM facility that
/// `HttpTransport::new` uses. No local certificate parser is introduced.
fn validate_public_ca_pem(pem: &str) -> ApiResult<()> {
    if pem.len() > MAX_CA_PEM_BYTES {
        return Err(ApiError::bad_request("trusted_ca_pem exceeds 65536 bytes"));
    }
    if pem.to_ascii_uppercase().contains("PRIVATE KEY") {
        return Err(ApiError::bad_request(
            "trusted_ca_pem must be a public certificate, not a private key",
        ));
    }
    // from_pem alone defers parsing on reqwest's rustls backend and even
    // accepts text with no certificates. Require a nonempty bundle, then let
    // the maintained TLS builder validate its DER without making a request.
    let invalid = || ApiError::bad_request("trusted_ca_pem is not a valid public certificate PEM");
    let certificates = Certificate::from_pem_bundle(pem.as_bytes()).map_err(|_| invalid())?;
    if certificates.is_empty() {
        return Err(invalid());
    }
    reqwest::Client::builder()
        .no_proxy()
        .tls_certs_merge(certificates)
        .build()
        .map_err(|_| invalid())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_json() -> serde_json::Value {
        serde_json::json!({
            "label": "Home controller",
            "base_url": "https://192.168.1.10/proxy/network/integration",
            "api_key": "unit-test-api-key",
            "site_allowlist": ["11111111-1111-4111-8111-111111111111"],
            "trusted_ca_pem": null
        })
    }

    fn body(value: serde_json::Value) -> CreateConnectionBody {
        serde_json::from_value(value).expect("valid test body")
    }

    fn validated(value: serde_json::Value) -> ValidatedConnection {
        validate_create_connection(body(value)).expect("valid test input")
    }

    fn test_public_ca_pem() -> String {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, KeyUsagePurpose};
        let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let key = KeyPair::generate().unwrap();
        params.self_signed(&key).unwrap().pem()
    }

    #[test]
    fn unknown_fields_are_rejected_by_every_request_shape() {
        let mut value = valid_json();
        value["unexpected"] = serde_json::json!(1);
        assert!(serde_json::from_value::<CreateConnectionBody>(value).is_err());

        let operation = serde_json::json!({
            "plan_id": Uuid::new_v4(),
            "request_id": Uuid::new_v4(),
            "unexpected": true
        });
        assert!(serde_json::from_value::<OperationRequest>(operation).is_err());

        let query = serde_json::json!({ "limit": 1, "offset": 0, "unexpected": true });
        assert!(serde_json::from_value::<ConnectionQuery>(query).is_err());

        let credential =
            serde_json::json!({ "expected_revision": 1, "api_key": "k", "unexpected": true });
        assert!(serde_json::from_value::<ReplaceCredentialBody>(credential).is_err());
    }

    #[test]
    fn hostname_opt_in_defaults_to_false_and_is_explicit() {
        assert!(!validated(valid_json()).allow_hostname());

        let mut value = valid_json();
        value["base_url"] =
            serde_json::json!("https://controller.example.test/proxy/network/integration");
        assert!(validate_create_connection(body(value.clone())).is_err());
        value["allow_hostname"] = serde_json::json!(true);
        assert!(validate_create_connection(body(value)).is_ok());
    }

    #[test]
    fn label_is_bounded_and_control_free() {
        for label in [String::new(), "a".repeat(129), "line\nbreak".to_owned()] {
            let mut value = valid_json();
            value["label"] = serde_json::json!(label);
            assert!(validate_create_connection(body(value)).is_err());
        }
        let mut ok = valid_json();
        ok["label"] = serde_json::json!("a".repeat(MAX_LABEL_CHARS));
        assert!(validate_create_connection(body(ok)).is_ok());
    }

    #[test]
    fn base_url_length_scheme_userinfo_query_fragment_and_path_are_checked() {
        let mut too_long = valid_json();
        too_long["base_url"] = serde_json::json!(format!(
            "https://192.168.1.10/proxy/network/integration{}",
            "x".repeat(MAX_BASE_URL_BYTES)
        ));
        assert!(validate_create_connection(body(too_long)).is_err());

        for url in [
            "http://192.168.1.10/proxy/network/integration",
            "https://user@192.168.1.10/proxy/network/integration",
            "https://user:pass@192.168.1.10/proxy/network/integration",
            "https://192.168.1.10/proxy/network/integration?x=1",
            "https://192.168.1.10/proxy/network/integration#fragment",
            "https://192.168.1.10/anything",
        ] {
            let mut value = valid_json();
            value["base_url"] = serde_json::json!(url);
            assert!(validate_create_connection(body(value)).is_err());
        }
    }

    #[test]
    fn site_allowlist_is_discovery_only_when_empty_and_otherwise_bounded() {
        let mut empty = valid_json();
        empty["site_allowlist"] = serde_json::json!([]);
        let discovery = validated(empty).controller_config().unwrap();
        assert!(discovery.site_allowlist().is_empty());
        assert!(!discovery.is_site_allowed("11111111-1111-4111-8111-111111111111"));

        let mut too_many = valid_json();
        too_many["site_allowlist"] =
            serde_json::json!((0..65).map(|i| format!("site-{i}")).collect::<Vec<_>>());
        assert!(validate_create_connection(body(too_many)).is_err());

        let mut duplicate = valid_json();
        duplicate["site_allowlist"] = serde_json::json!(["site-a", "site-a"]);
        assert!(validate_create_connection(body(duplicate)).is_err());

        for bad in ["", "../x", "a/b", "a?b", "a#b", "a b", "a%2f"] {
            let mut value = valid_json();
            value["site_allowlist"] = serde_json::json!([bad]);
            assert!(validate_create_connection(body(value)).is_err());
        }
    }

    #[test]
    fn api_key_is_bounded_for_both_bodies() {
        let mut empty = valid_json();
        empty["api_key"] = serde_json::json!("");
        assert!(validate_create_connection(body(empty)).is_err());

        let mut too_long = valid_json();
        too_long["api_key"] = serde_json::json!("k".repeat(MAX_API_KEY_BYTES + 1));
        assert!(validate_create_connection(body(too_long)).is_err());

        let mut control = valid_json();
        control["api_key"] = serde_json::json!("abc\u{0001}def");
        assert!(validate_create_connection(body(control)).is_err());

        let replacement = serde_json::json!({
            "expected_revision": 2,
            "api_key": "x".repeat(MAX_API_KEY_BYTES + 1)
        });
        let body: ReplaceCredentialBody = serde_json::from_value(replacement).unwrap();
        assert!(validate_replace_credential(body).is_err());
    }

    #[test]
    fn ca_pem_is_bounded_public_and_parseable() {
        let mut too_long = valid_json();
        too_long["trusted_ca_pem"] = serde_json::json!("x".repeat(MAX_CA_PEM_BYTES + 1));
        assert!(validate_create_connection(body(too_long)).is_err());

        let mut private = valid_json();
        private["trusted_ca_pem"] = serde_json::json!(
            "-----BEGIN RSA PRIVATE KEY-----\nQQ==\n-----END RSA PRIVATE KEY-----\n"
        );
        assert!(validate_create_connection(body(private)).is_err());

        let mut malformed = valid_json();
        malformed["trusted_ca_pem"] = serde_json::json!("this is not a certificate");
        assert!(validate_create_connection(body(malformed)).is_err());
        let mut invalid_der = valid_json();
        invalid_der["trusted_ca_pem"] =
            serde_json::json!("-----BEGIN CERTIFICATE-----\nQQ==\n-----END CERTIFICATE-----\n");
        assert!(validate_create_connection(body(invalid_der)).is_err());

        let mut public = valid_json();
        public["trusted_ca_pem"] = serde_json::json!(test_public_ca_pem());
        let validated = validated(public);
        assert!(validated.trusted_ca_pem().is_some());
        assert!(validated
            .controller_config()
            .unwrap()
            .trusted_ca_pem()
            .is_some());
    }

    #[test]
    fn connection_query_is_bounded_by_the_count_cap() {
        assert_eq!(
            validate_connection_query(&ConnectionQuery {
                limit: None,
                offset: None
            })
            .unwrap(),
            (32, 0)
        );
        assert!(validate_connection_query(&ConnectionQuery {
            limit: Some(0),
            offset: None
        })
        .is_err());
        assert!(validate_connection_query(&ConnectionQuery {
            limit: Some(33),
            offset: None
        })
        .is_err());
        assert!(validate_connection_query(&ConnectionQuery {
            limit: Some(32),
            offset: Some(33)
        })
        .is_err());
        assert_eq!(
            validate_connection_query(&ConnectionQuery {
                limit: Some(32),
                offset: Some(32)
            })
            .unwrap(),
            (32, 32)
        );
    }

    #[test]
    fn operation_request_rejects_nil_ids() {
        let valid = OperationRequest {
            plan_id: Uuid::new_v4(),
            request_id: Uuid::new_v4(),
        };
        assert!(validate_operation_request(&valid).is_ok());
        let nil = Uuid::nil();
        assert!(validate_operation_request(&OperationRequest {
            plan_id: nil,
            request_id: Uuid::new_v4()
        })
        .is_err());
        assert!(validate_operation_request(&OperationRequest {
            plan_id: Uuid::new_v4(),
            request_id: nil
        })
        .is_err());
    }

    #[test]
    fn replace_credential_requires_positive_revision_and_valid_key() {
        let valid = serde_json::json!({ "expected_revision": 4, "api_key": "replacement-key" });
        let body: ReplaceCredentialBody = serde_json::from_value(valid).unwrap();
        let validated = validate_replace_credential(body).unwrap();
        assert_eq!(validated.expected_revision(), 4);
        assert_eq!(validated.credential_payload(), "replacement-key");

        for revision in [0, -1] {
            let value = serde_json::json!({ "expected_revision": revision, "api_key": "k" });
            let body: ReplaceCredentialBody = serde_json::from_value(value).unwrap();
            assert!(validate_replace_credential(body).is_err());
        }
        let empty = serde_json::json!({ "expected_revision": 1, "api_key": "" });
        let body: ReplaceCredentialBody = serde_json::from_value(empty).unwrap();
        assert!(validate_replace_credential(body).is_err());
    }

    #[test]
    fn built_config_redacts_the_api_key_in_debug() {
        const SECRET: &str = "unit-test-redaction-marker-7f3c";
        let mut value = valid_json();
        value["api_key"] = serde_json::json!(SECRET);
        let validated = validated(value);
        assert_eq!(validated.credential_payload(), SECRET);
        let debug = format!("{:?}", validated.controller_config().unwrap());
        assert!(debug.contains("REDACTED"));
        assert!(!debug.contains(SECRET));
    }
}
