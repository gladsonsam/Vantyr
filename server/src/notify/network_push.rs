//! Recipient-scoped network push transport. Authorization and target leases are
//! the caller's responsibility; this adapter never enumerates browser records.
//! It sends only an encrypted wake-up hint. The browser must fetch alert details
//! through the authenticated household API before displaying sensitive content.
use super::web_push::WebPushNotifier;
use crate::{config::VapidConfig, platform::push::db::WebPushSubscription};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;
use vantyr_network_subscriptions::resolve::{SystemLookup, VettedResolver};

/// Deliberately no free-text fields, endpoints, URLs, device or person identity.
#[derive(Serialize)]
pub(crate) struct Hint {
    kind: &'static str,
    household_id: Uuid,
    delivery_id: Uuid,
    target_id: Uuid,
    expires_at: DateTime<Utc>,
}
impl Hint {
    pub(crate) fn new(
        household_id: Uuid,
        delivery_id: Uuid,
        target_id: Uuid,
        expires_at: DateTime<Utc>,
    ) -> Option<Self> {
        if household_id.is_nil() || delivery_id.is_nil() || target_id.is_nil() {
            return None;
        }
        Some(Self {
            kind: "network_alert",
            household_id,
            delivery_id,
            target_id,
            expires_at: expires_at.min(Utc::now() + chrono::Duration::minutes(5)),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Accepted by the push service, not proof of browser/OS delivery.
    Accepted,
    Gone,
    Retryable,
    Rejected,
    Expired,
}

pub(crate) struct Sender {
    signer: WebPushNotifier,
    client: reqwest::Client,
    #[cfg(test)]
    fixture_origin: Option<String>,
    #[cfg(test)]
    fixture_rewrite: Option<(String, String)>,
}

/// Opaque subscription capabilities may contain a query, but never userinfo or
/// fragments. Literal hosts are rejected here; the maintained resolver checks
/// every DNS answer and gives reqwest exactly that vetted address set.
fn endpoint(raw: &str) -> Option<url::Url> {
    if raw.len() > 4096 {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return None;
    }
    match url.host()? {
        url::Host::Domain(host) if host.contains('.') && !host.ends_with('.') => Some(url),
        // Public literals could skip reqwest's DNS policy. Keep one auditable
        // path for production push service addresses.
        _ => None,
    }
}

/// Validate the browser's public encryption material before persisting it. No
/// request is sent here and validation errors never echo capability URLs/keys.
pub(crate) fn valid_subscription(endpoint_url: &str, p256dh: &str, auth: &str) -> bool {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    endpoint(endpoint_url).is_some()
        && p256dh.len() <= 128
        && auth.len() <= 64
        && URL_SAFE_NO_PAD
            .decode(p256dh)
            .ok()
            .is_some_and(|key| key.len() == 65 && p256::PublicKey::from_sec1_bytes(&key).is_ok())
        && URL_SAFE_NO_PAD
            .decode(auth)
            .ok()
            .is_some_and(|key| key.len() == 16)
}

/// One production transport policy for both notification paths. No redirects,
/// ambient proxies or private DNS destinations, and no permissive fallback.
pub(super) fn public_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(VettedResolver::new(Arc::new(SystemLookup))))
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(6))
        .build()
}

impl Sender {
    #[cfg(test)]
    pub(crate) fn public_key(&self) -> &str {
        self.signer.public_key()
    }
    pub(crate) fn new(pool: PgPool, vapid: &VapidConfig) -> anyhow::Result<Self> {
        super::keys::validate(vapid)?;
        let client = public_client()?;
        Ok(Self {
            signer: WebPushNotifier::new(pool, vapid)?,
            client,
            #[cfg(test)]
            fixture_origin: None,
            #[cfg(test)]
            fixture_rewrite: None,
        })
    }

    /// Test-only routing of one exact public push origin to an owned TLS
    /// receiver. No runtime flag, environment variable or production trust hole.
    #[cfg(test)]
    pub(crate) fn for_owned_tls(
        pool: PgPool,
        keys: &VapidConfig,
        origin: &str,
        receiver: &str,
        ca: &str,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            endpoint(origin).is_some(),
            "fixture source must pass production URL policy"
        );
        let destination = url::Url::parse(receiver)?;
        anyhow::ensure!(
            destination.scheme() == "https" && destination.host_str() == Some("localhost"),
            "owned TLS receiver only"
        );
        let mut out = Self::new(pool, keys)?;
        out.client = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_pem(ca.as_bytes())?)
            .timeout(Duration::from_secs(6))
            .build()?;
        out.fixture_rewrite = Some((origin.to_owned(), receiver.to_owned()));
        Ok(out)
    }

    pub(crate) async fn send(&self, sub: &WebPushSubscription, hint: &Hint) -> Outcome {
        let now = Utc::now();
        let seconds = hint.expires_at.signed_duration_since(now).num_seconds();
        if seconds <= 0 {
            return Outcome::Expired;
        }
        let allowed = endpoint(&sub.endpoint).is_some();
        #[cfg(test)]
        let allowed = if let Some(origin) = &self.fixture_origin {
            // Only compiled into tests, exact private fixture origin. Production
            // has neither a trust override nor a private-address allow switch.
            url::Url::parse(&sub.endpoint).is_ok_and(|u| {
                u.origin().ascii_serialization() == *origin
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.fragment().is_none()
            })
        } else {
            allowed
        };
        if !allowed {
            return Outcome::Rejected;
        }
        let content = match serde_json::to_vec(hint) {
            Ok(v) => v,
            Err(_) => return Outcome::Rejected,
        };
        let request = match self.signer.build_request_with_ttl(
            sub,
            &content,
            Duration::from_secs(seconds.min(300) as u64),
        ) {
            Ok(v) => v,
            Err(_) => return Outcome::Rejected,
        };
        let (parts, body) = request.into_parts();
        let destination = parts.uri.to_string();
        #[cfg(test)]
        let destination = if let Some((source, target)) = &self.fixture_rewrite {
            if destination == *source || destination.starts_with(&format!("{source}/")) {
                format!("{}{}", target, &destination[source.len()..])
            } else {
                return Outcome::Rejected;
            }
        } else {
            destination
        };
        let mut request = self.client.post(destination);
        for (name, value) in &parts.headers {
            request = request.header(name, value);
        }
        // Never read or log the provider body, endpoint or encryption keys.
        // All caller-visible failures are closed codes, with no reqwest URL.
        match request.body(body).send().await {
            Ok(response) => match response.status().as_u16() {
                200..=299 => Outcome::Accepted,
                404 | 410 => Outcome::Gone,
                408 | 425 | 429 | 500..=599 => Outcome::Retryable,
                _ => Outcome::Rejected,
            },
            Err(_) => Outcome::Retryable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use p256::elliptic_curve::{sec1::ToSec1Point, Generate};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use vantyr_network_subscriptions::resolve::is_public_global;

    fn vapid() -> VapidConfig {
        let secret = p256::SecretKey::generate();
        VapidConfig {
            public_key: URL_SAFE_NO_PAD.encode(secret.public_key().to_sec1_point(false).as_bytes()),
            private_key: URL_SAFE_NO_PAD.encode(secret.to_bytes()),
            subject: "mailto:parent@example.test".into(),
        }
    }

    #[test]
    fn scoped_push_hints_have_no_sensitive_content_and_reject_private_endpoints() {
        for bad in [
            "http://push.example.test/a",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "https://user@push.example.test/a",
            "https://push.example.test:444/a",
            "https://push.example.test/a#secret",
        ] {
            assert!(endpoint(bad).is_none());
        }
        assert!(endpoint("https://push.example.test/capability?opaque=secret").is_some());
        for ip in [
            "127.0.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public_global(ip.parse().unwrap()));
        }
        let hint = Hint::new(Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Utc::now()).unwrap();
        let value = serde_json::to_value(hint).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 5);
        assert_eq!(value["kind"], "network_alert");
        assert!(Hint::new(Uuid::nil(), Uuid::new_v4(), Uuid::new_v4(), Utc::now()).is_none());
    }

    /// Real TLS, maintained payload encryption/signing, actual HTTP response
    /// classification. No external subscription or service is contacted.
    #[tokio::test]
    async fn scoped_push_transport_encrypts_hints_and_never_follows_redirects() {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!("https://localhost:{}", address.port());
        let task = tokio::spawn(async move {
            let mut captured = Vec::new();
            for status in [201, 410, 429, 302] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut stream = acceptor.accept(socket).await.unwrap();
                let mut raw = Vec::new();
                let mut buf = [0; 2048];
                loop {
                    let count = stream.read(&mut buf).await.unwrap();
                    assert!(count > 0);
                    raw.extend_from_slice(&buf[..count]);
                    assert!(raw.len() <= 8192);
                    let mut headers = [httparse::EMPTY_HEADER; 32];
                    let mut request = httparse::Request::new(&mut headers);
                    if let httparse::Status::Complete(offset) = request.parse(&raw).unwrap() {
                        let length: usize = request
                            .headers
                            .iter()
                            .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                            .map(|h| std::str::from_utf8(h.value).unwrap().parse().unwrap())
                            .unwrap();
                        if raw.len() >= offset + length {
                            break;
                        }
                    }
                }
                captured.push(raw);
                stream.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: 0\r\nLocation: https://127.0.0.1/forbidden\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            }
            captured
        });
        struct Guard(tokio::task::AbortHandle);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let _guard = Guard(task.abort_handle());
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@localhost/unused")
            .unwrap();
        let mut sender = Sender::new(pool, &vapid()).unwrap();
        sender.client = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_der(cert.cert.der()).unwrap())
            .resolve("localhost", address)
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        sender.fixture_origin = Some(origin.clone());
        let browser = p256::SecretKey::generate();
        let sub = WebPushSubscription {
            id: 1,
            endpoint: format!("{origin}/owned-endpoint"),
            p256dh: URL_SAFE_NO_PAD.encode(browser.public_key().to_sec1_point(false).as_bytes()),
            auth: URL_SAFE_NO_PAD.encode([19; 16]),
        };
        let hint = Hint::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
        for expected in [
            Outcome::Accepted,
            Outcome::Gone,
            Outcome::Retryable,
            Outcome::Rejected,
        ] {
            assert_eq!(sender.send(&sub, &hint).await, expected);
        }
        let captured = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();
        for raw in captured {
            let boundary = raw.windows(4).position(|v| v == b"\r\n\r\n").unwrap() + 4;
            let headers = String::from_utf8_lossy(&raw[..boundary]).to_ascii_lowercase();
            assert!(headers.contains("content-encoding: aes128gcm"));
            assert!(headers.contains("authorization: vapid "));
            let ttl: u64 = headers
                .lines()
                .find_map(|line| line.strip_prefix("ttl: "))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert!((1..=300).contains(&ttl));
            assert!(raw[boundary..].len() > 86);
            assert!(!raw[boundary..].windows(13).any(|v| v == b"network_alert"));
        }
        let expired = Hint::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Utc::now() - chrono::Duration::seconds(1),
        )
        .unwrap();
        assert_eq!(sender.send(&sub, &expired).await, Outcome::Expired);
    }
}
