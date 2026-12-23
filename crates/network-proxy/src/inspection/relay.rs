//! Decrypted HTTP relay for the OPTIONAL inspection path.
//!
//! `TlsAcceptorService` (Rama's maintained rustls acceptor) terminates only the
//! downstream client TLS. The already validated, already TLS-connected
//! upstream socket becomes the one HTTP/1 client connection of the session —
//! there is no second dial, no second DNS lookup and no fallback to an opaque
//! tunnel if any of this fails. The inner HTTP request is re-checked against
//! the full CONNECT authority (host and port) with Rama's maintained
//! authority/URI parser, and stripped of proxy credentials and forwarding
//! metadata before it reaches the origin. A nested CONNECT is refused inside
//! the decrypted stream.
//!
//! Rama's `HttpMitmRelay` is not used: it strips hop-by-hop headers before any
//! middleware runs, which would hide the malformed `Connection` headers that
//! have to be refused here, in both directions.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rama::error::{BoxError, BoxErrorExt as _};
use rama::extensions::{Extension, ExtensionsRef};
use rama::graceful::{Cause, Scope, WeakScope};
use rama::http::client::http_connect;
use rama::http::conn::TargetHttpVersion;
use rama::http::header::{self, HeaderName, HeaderValue};
use rama::http::headers::{Connection, HeaderMapExt as _};
use rama::http::layer::remove_header::{
    remove_hop_by_hop_request_headers, remove_hop_by_hop_response_headers,
    remove_proxy_auth_request_headers, remove_proxy_auth_response_headers,
    RemoveRequestHeaderLayer,
};
use rama::http::layer::upgrade::Upgraded;
use rama::http::server::HttpServer;
use rama::http::{Body, Method, Request, Response, StatusCode, Version};
use rama::io::{AbortableIo, Bridge, BridgeIo};
use rama::net::address::{HostWithOptPort, HostWithPort, OptPort};
use rama::net::client::ConnectRequest;
use rama::service::service_fn;
use rama::tls::rustls::server::{TlsAcceptorService, TlsStream};
use rama::tls::server::TlsServerConfig;
use rama::{Layer, Service};

use super::{InnerPolicyError, InspectPolicy};
use crate::auth::{proxy_authentication_required, AuthError};
use crate::bound::limit_head_time;
use crate::config::canonical_host;
use crate::generation::AdmissionGate;
use crate::server::{add_missing_date, MAX_RESPONSE_HEADERS};
use crate::session_evidence::SESSION_EVIDENCE_HEADER;
use crate::timeout_body::deadline_body;

/// Port applied when an inner authority omits its port. The inspected tunnel
/// is always TLS, and the CONNECT side applies the same default.
const DEFAULT_TUNNEL_PORT: u16 = 443;

/// Request head limits inside the tunnel. Rama's defaults are 4096 fields and
/// 1 MiB.
const MAX_REQUEST_HEADERS: usize = 100;
const MAX_REQUEST_HEAD_BYTES: usize = 8192 + 4096 * 100;

/// Extension carrying the per-CONNECT issued TLS config and the authority it
/// was issued for. Inserted into the public `UpgradeOutput.extensions` before
/// the 200 is written, and applied by Rama to `Upgraded` (and therefore to
/// `BridgeIo`) on success.
#[derive(Clone, Debug)]
pub(crate) struct PreparedInspect {
    pub(crate) config: TlsServerConfig,
    pub(crate) target: HostWithPort,
}

impl Extension for PreparedInspect {}

/// Bounds applied inside the decrypted connection. The outer listener bounds
/// the plaintext CONNECT head and the raw tunnel; these bound the decrypted
/// h1 stream and both TLS directions.
#[derive(Clone, Copy)]
pub(crate) struct RelayLimits {
    pub(crate) header_timeout: Duration,
    pub(crate) body_deadline: Duration,
    pub(crate) max_body_bytes: usize,
    pub(crate) session_timeout: Duration,
}

/// Service registered with `EagerHttpProxyConnector` for the inspected path.
#[derive(Clone)]
pub(crate) struct InspectRelay {
    scope: WeakScope,
    admission: AdmissionGate,
    limits: RelayLimits,
}

impl InspectRelay {
    pub(crate) fn new(scope: WeakScope, admission: AdmissionGate, limits: RelayLimits) -> Self {
        Self {
            scope,
            admission,
            limits,
        }
    }
}

impl<Upstream> Service<BridgeIo<Upgraded, Upstream>> for InspectRelay
where
    Upstream: rama::io::Io + Unpin + ExtensionsRef + Send + 'static,
{
    type Output = ();
    type Error = BoxError;

    async fn serve(&self, bridge: BridgeIo<Upgraded, Upstream>) -> Result<(), BoxError> {
        let prepared = bridge
            .extensions()
            .get_ref::<PreparedInspect>()
            .cloned()
            .ok_or_else(|| BoxError::from_static_str("inspection: missing prepared leaf config"))?;
        let policy = bridge
            .extensions()
            .get_ref::<InspectPolicy>()
            .cloned()
            .ok_or_else(|| BoxError::from_static_str("inspection: missing policy context"))?;

        let Bridge { ingress, egress } = bridge;
        let inner = RelayInner {
            // Keep the full CONNECT host *and* port. The decrypted request is
            // checked against both, and the Host forwarded upstream is rebuilt
            // from this same pinned authority (explicit port included).
            expected: prepared.target.canonicalize(),
            policy,
            limits: self.limits,
            scope: self.scope.clone(),
            upstream: Arc::new(Mutex::new(Some(egress.into_inner()))),
        };
        let acceptor = TlsAcceptorService::new(prepared.config, inner, false);
        tokio::select! {
            biased;
            _ = self.admission.closed() => Ok(()),
            result = tokio::time::timeout(
                self.limits.session_timeout,
                acceptor.serve(ingress.into_inner()),
            ) => {
                match result {
                    Ok(result) => result,
                    Err(_) => Err(BoxError::from_static_str("inspection decrypted session timed out")),
                }
            }
        }
    }
}

/// Owns the one pre-established upstream socket and serves decrypted HTTP/1
/// from the downstream TLS stream over it.
#[derive(Clone)]
struct RelayInner<Upstream> {
    expected: HostWithPort,
    policy: InspectPolicy,
    limits: RelayLimits,
    scope: WeakScope,
    upstream: Arc<Mutex<Option<Upstream>>>,
}

impl<Upstream> Service<TlsStream<Upgraded>> for RelayInner<Upstream>
where
    Upstream: rama::io::Io + Unpin + ExtensionsRef + Send + 'static,
{
    type Output = ();
    type Error = BoxError;

    async fn serve(&self, decrypted: TlsStream<Upgraded>) -> Result<(), BoxError> {
        let upstream = self
            .upstream
            .lock()
            .map_err(|_| BoxError::from_static_str("inspection: upstream slot poisoned"))?
            .take()
            .ok_or_else(|| BoxError::from_static_str("inspection: upstream already consumed"))?;

        // The socket is already open: this only starts an HTTP client on it.
        // The version is required, so a transport that negotiated anything
        // else is refused.
        let connection = ConnectRequest::new(self.expected.clone());
        connection
            .extensions
            .insert(TargetHttpVersion(Version::HTTP_11));
        let client = http_connect::<_, _, Body>(upstream, connection, self.scope.clone())
            .await?
            .conn;
        let service = InspectService {
            // `Arc`: the HTTP server clones its service, the client cannot be.
            inner: Arc::new(
                (
                    RemoveRequestHeaderLayer::hop_by_hop_strict(),
                    RemoveRequestHeaderLayer::proxy_auth(),
                    RemoveRequestHeaderLayer::forwarding_metadata(),
                )
                    .into_layer(client),
            ),
            pinned_authority: self.expected.to_string(),
            expected: self.expected.clone(),
            policy: self.policy.clone(),
            body_deadline: self.limits.body_deadline,
            max_body_bytes: self.limits.max_body_bytes,
        };

        let mut server = HttpServer::new_http1(self.scope.clone());
        limit_head_time(server.http1_mut(), self.limits.header_timeout);
        server.http1_mut().set_max_headers(MAX_REQUEST_HEADERS);
        server
            .http1_mut()
            .try_set_max_buf_size(MAX_REQUEST_HEAD_BYTES)?;

        // Once the upstream fails, the whole session ends: its one connection
        // cannot be replaced, and nothing else may be sent on it.
        let session = Scope::new();
        let ingress = AbortableIo::new(&session, decrypted);
        server
            .serve(
                ingress,
                service_fn(move |request: Request| {
                    let service = service.clone();
                    let session = session.clone();
                    async move {
                        let mut response = if session.is_aborted() {
                            upstream_failed()
                        } else {
                            service.serve(request).await.unwrap_or_else(|error| {
                                tracing::debug!(%error, "inspected upstream request failed");
                                session.abort(Cause::Reason("inspected upstream failed"));
                                upstream_failed()
                            })
                        };
                        add_missing_date(&mut response);
                        Ok::<_, Infallible>(response)
                    }
                }),
            )
            .await
    }
}

/// Best effort: the client side is usually closed before this is written.
fn upstream_failed() -> Response {
    let mut response = status(StatusCode::BAD_GATEWAY, "upstream request failed");
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// Service in front of the decrypted upstream client. It is the only place
/// that sees the inner request, so it re-asserts the authority and removes
/// everything the outer proxy already strips for plain HTTP forwarding.
#[derive(Clone)]
struct InspectService<S> {
    inner: S,
    expected: HostWithPort,
    pinned_authority: String,
    policy: InspectPolicy,
    body_deadline: Duration,
    max_body_bytes: usize,
}

impl<S> Service<Request> for InspectService<S>
where
    S: Service<Request, Output = Response> + Clone,
    S::Error: Into<BoxError>,
{
    type Output = Response;
    type Error = BoxError;

    async fn serve(&self, mut request: Request) -> Result<Response, BoxError> {
        if self.policy.stopping() {
            return Ok(status(
                StatusCode::SERVICE_UNAVAILABLE,
                "proxy generation is stopping",
            ));
        }
        if request.version() == Version::HTTP_2 {
            return Ok(status(
                StatusCode::HTTP_VERSION_NOT_SUPPORTED,
                "HTTP/2 is not supported by Vantyr inspection",
            ));
        }
        if request.headers().typed_try_get::<Connection>().is_err() {
            return Ok(status(
                StatusCode::BAD_REQUEST,
                "malformed Connection header",
            ));
        }
        if request.headers().contains_key(header::UPGRADE)
            || request
                .headers()
                .get_all(header::CONNECTION)
                .iter()
                .any(|value| {
                    value.to_str().is_ok_and(|v| {
                        v.split(',')
                            .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
                    })
                })
        {
            return Ok(status(
                StatusCode::METHOD_NOT_ALLOWED,
                "WebSocket and other upgrades are not supported by Vantyr inspection",
            ));
        }

        // The inner authority cannot escape the CONNECT authority. This is
        // checked after the egress socket was already pinned to that authority,
        // so a hostile Host can never reroute the upstream connection. Both
        // host and port are checked with Rama's authority parser, and a
        // nested CONNECT is refused here before it can reach any dial.
        if let Err(error) = validate_inner_authority(&request, &self.expected) {
            let (code, message) = match error {
                AuthorityError::NestedConnect => (
                    StatusCode::METHOD_NOT_ALLOWED,
                    "nested CONNECT is not supported by Vantyr inspection",
                ),
                AuthorityError::MalformedHost
                | AuthorityError::Disagreement
                | AuthorityError::Mismatch => (
                    StatusCode::FORBIDDEN,
                    "inner request authority does not match the CONNECT authority",
                ),
            };
            return Ok(status(code, message));
        }

        let (decision, observation) = match self.policy.evaluate(
            &request,
            &self.expected.host.to_str(),
            &self.pinned_authority,
        ) {
            Ok(result) => result,
            Err(InnerPolicyError::Auth(error)) => {
                let mut response = match error {
                    AuthError::Evidence(failure) => status(StatusCode::FORBIDDEN, failure.code()),
                    _ => proxy_authentication_required(),
                };
                response
                    .headers_mut()
                    .insert(header::CONNECTION, HeaderValue::from_static("close"));
                return Ok(response);
            }
            Err(InnerPolicyError::InvalidPath) => {
                let mut response = status(
                    StatusCode::BAD_REQUEST,
                    "inspected request path is ambiguous or out of bounds",
                );
                response
                    .headers_mut()
                    .insert(header::CONNECTION, HeaderValue::from_static("close"));
                return Ok(response);
            }
        };
        if !decision.allow {
            self.policy.record(observation, Some(403));
            let mut response = status(StatusCode::FORBIDDEN, &decision.reason_code);
            response
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
            return Ok(response);
        }

        // Scrub before rebuilding the pinned Host. A client must not be able
        // to remove that rebuilt authority by nominating Host in Connection.
        remove_hop_by_hop_request_headers(request.headers_mut());
        // Hop-by-hop and forwarding layers remove the metadata; remove the
        // proxy credential explicitly as well so there is no reliance on a
        // single layer's header list.
        remove_proxy_auth_request_headers(request.headers_mut());
        // Session evidence is worker-internal too: strip it on the decrypted
        // path with the same explicitness as the proxy credential.
        request
            .headers_mut()
            .remove(HeaderName::from_static(SESSION_EVIDENCE_HEADER));
        request.headers_mut().insert(
            header::HOST,
            HeaderValue::from_str(&self.pinned_authority)
                .map_err(|error| BoxError::from(format!("invalid pinned Host: {error}")))?,
        );

        let declared = request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok());
        if declared.is_some_and(|len| len > self.max_body_bytes) {
            self.policy.record(observation, Some(413));
            let mut response = status(StatusCode::PAYLOAD_TOO_LARGE, "request body exceeds limit");
            response
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
            return Ok(response);
        }

        let (parts, body) = request.into_parts();
        let body = deadline_body(body.limited(self.max_body_bytes), self.body_deadline);
        let request = Request::from_parts(parts, body);
        // This mutex-linearized point admits this inner forward, not a promise
        // that already transmitted bytes cannot arrive after stop closes.
        if !self.policy.forwarding_admitted() {
            return Ok(status(
                StatusCode::SERVICE_UNAVAILABLE,
                "proxy generation is stopping",
            ));
        }
        let mut response = match self.inner.serve(request).await {
            Ok(response) => response,
            Err(error) => {
                self.policy.record(observation, None);
                return Err(error.into());
            }
        };
        if response.headers().typed_try_get::<Connection>().is_err() {
            self.policy.record(observation, Some(502));
            return Ok(status(
                StatusCode::BAD_GATEWAY,
                "malformed upstream Connection header",
            ));
        }
        if response.headers().len() > MAX_RESPONSE_HEADERS {
            self.policy.record(observation, Some(502));
            return Ok(status(
                StatusCode::BAD_GATEWAY,
                "too many upstream response headers",
            ));
        }
        remove_hop_by_hop_response_headers(response.headers_mut());
        remove_proxy_auth_response_headers(response.headers_mut());
        self.policy
            .record(observation, Some(response.status().as_u16()));
        Ok(response.map(|body| deadline_body(body, self.body_deadline)))
    }
}

/// Why a decrypted request's authority was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthorityError {
    NestedConnect,
    MalformedHost,
    Disagreement,
    Mismatch,
}

/// Normalized inner authority: canonical host plus the effective port.
#[derive(Clone, Debug, PartialEq, Eq)]
struct InnerAuthority {
    host: String,
    port: u16,
}

impl InnerAuthority {
    fn from_parts(host: &str, port: OptPort) -> Result<Self, AuthorityError> {
        // A bare trailing colon is valid RFC 3986 but not a usable Host value.
        if matches!(port, OptPort::Empty) {
            return Err(AuthorityError::MalformedHost);
        }
        Ok(Self {
            host: canonical_host(host),
            port: port.as_u16().unwrap_or(DEFAULT_TUNNEL_PORT),
        })
    }
}

/// Parse a Host header value with Rama's maintained address parser. Requiring
/// exactly one field-value closes the duplicate / ambiguous Host case without
/// selecting a winner.
fn authority_from_host(request: &Request) -> Result<InnerAuthority, AuthorityError> {
    let mut values = request.headers().get_all(header::HOST).iter();
    let value = values.next().ok_or(AuthorityError::MalformedHost)?;
    if values.next().is_some() {
        return Err(AuthorityError::MalformedHost);
    }
    let value = value.to_str().map_err(|_| AuthorityError::MalformedHost)?;
    let parsed = HostWithOptPort::try_from(value).map_err(|_| AuthorityError::MalformedHost)?;
    InnerAuthority::from_parts(&parsed.host.to_str(), parsed.port)
}

/// An absolute-form request carries a second authority in its URI. Parse it
/// with Rama's URI parser so it can be compared to the Host field.
fn authority_from_uri(request: &Request) -> Result<Option<InnerAuthority>, AuthorityError> {
    let Some(authority) = request.uri().authority() else {
        return Ok(None);
    };
    // Credentials in an inner URI have no place on a pinned upstream socket.
    if authority.userinfo().is_some() {
        return Err(AuthorityError::MalformedHost);
    }
    Some(InnerAuthority::from_parts(
        &authority.host().to_str(),
        authority.port(),
    ))
    .transpose()
}

/// Validate the decrypted request against the CONNECT authority. No network
/// work happens here: the upstream socket is already pinned before this runs.
fn validate_inner_authority(
    request: &Request,
    expected: &HostWithPort,
) -> Result<(), AuthorityError> {
    if request.method() == Method::CONNECT {
        return Err(AuthorityError::NestedConnect);
    }
    // An inspected stream is an HTTPS origin. An absolute URI must not
    // relabel it as plaintext or another application protocol.
    if request
        .uri()
        .scheme_str()
        .is_some_and(|scheme| !scheme.eq_ignore_ascii_case("https"))
    {
        return Err(AuthorityError::Mismatch);
    }
    let host_authority = authority_from_host(request)?;
    if let Some(uri_authority) = authority_from_uri(request)? {
        if uri_authority != host_authority {
            return Err(AuthorityError::Disagreement);
        }
    }
    let expected_authority =
        InnerAuthority::from_parts(&expected.host.to_str(), OptPort::Set(expected.port))
            .map_err(|_| AuthorityError::Mismatch)?;
    if host_authority != expected_authority {
        return Err(AuthorityError::Mismatch);
    }
    Ok(())
}

fn status(code: StatusCode, message: &str) -> Response {
    let mut response = Response::new(Body::from(message.to_owned()));
    *response.status_mut() = code;
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use rama::net::uri::Uri;

    fn request(uri: &str, host: Option<&str>) -> Request {
        let mut builder = Request::builder().uri(uri);
        if let Some(host) = host {
            builder = builder.header(header::HOST, host);
        }
        builder.body(Body::empty()).unwrap()
    }

    #[test]
    fn host_and_port_match_the_connect_authority() {
        let target = HostWithPort::try_from("origin.test:8443").unwrap();
        assert_eq!(
            validate_inner_authority(&request("/", Some("origin.test:8443")), &target),
            Ok(())
        );
        // A default port may be left implicit on the wire.
        let default = HostWithPort::try_from("origin.test:443").unwrap();
        assert_eq!(
            validate_inner_authority(&request("/", Some("origin.test")), &default),
            Ok(())
        );
    }

    #[test]
    fn port_and_host_mismatches_are_refused() {
        let target = HostWithPort::try_from("origin.test:8443").unwrap();
        assert_eq!(
            validate_inner_authority(&request("/", Some("origin.test:8444")), &target),
            Err(AuthorityError::Mismatch)
        );
        // Omitting a non-default port is not the CONNECT authority.
        assert_eq!(
            validate_inner_authority(&request("/", Some("origin.test")), &target),
            Err(AuthorityError::Mismatch)
        );
        assert_eq!(
            validate_inner_authority(&request("/", Some("evil.test:8443")), &target),
            Err(AuthorityError::Mismatch)
        );
    }

    #[test]
    fn absolute_form_uri_must_agree_with_host() {
        let target = HostWithPort::try_from("origin.test:8443").unwrap();
        assert_eq!(
            validate_inner_authority(
                &request("https://origin.test:8443/", Some("origin.test:8443")),
                &target
            ),
            Ok(())
        );
        assert_eq!(
            validate_inner_authority(
                &request("https://origin.test:8443/", Some("evil.test:8443")),
                &target
            ),
            Err(AuthorityError::Disagreement)
        );
        assert_eq!(
            validate_inner_authority(
                &request("https://origin.test:8444/", Some("origin.test:8443")),
                &target
            ),
            Err(AuthorityError::Disagreement)
        );
    }

    #[test]
    fn bracketed_ipv6_authority_is_supported() {
        let target = HostWithPort::try_from("[::1]:8443").unwrap();
        assert_eq!(
            validate_inner_authority(&request("/", Some("[::1]:8443")), &target),
            Ok(())
        );
        assert_eq!(
            validate_inner_authority(&request("https://[::1]:8443/", Some("[::1]:8443")), &target),
            Ok(())
        );
        assert_eq!(
            validate_inner_authority(&request("/", Some("[::1]:8444")), &target),
            Err(AuthorityError::Mismatch)
        );
    }

    #[test]
    fn missing_duplicate_and_malformed_host_are_refused() {
        let target = HostWithPort::try_from("origin.test:8443").unwrap();
        assert_eq!(
            validate_inner_authority(&request("/", None), &target),
            Err(AuthorityError::MalformedHost)
        );
        let duplicate = Request::builder()
            .uri("/")
            .header(header::HOST, "origin.test:8443")
            .header(header::HOST, "origin.test:8443")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            validate_inner_authority(&duplicate, &target),
            Err(AuthorityError::MalformedHost)
        );
        assert_eq!(
            validate_inner_authority(&request("/", Some("origin.test:")), &target),
            Err(AuthorityError::MalformedHost)
        );
        assert_eq!(
            validate_inner_authority(&request("/", Some("origin.test:notaport")), &target),
            Err(AuthorityError::MalformedHost)
        );
    }

    #[test]
    fn nested_connect_is_refused() {
        let target = HostWithPort::try_from("origin.test:8443").unwrap();
        let nested = Request::builder()
            .method(Method::CONNECT)
            .uri(Uri::parse_authority_form("origin.test:8443").unwrap())
            .header(header::HOST, "origin.test:8443")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            validate_inner_authority(&nested, &target),
            Err(AuthorityError::NestedConnect)
        );
    }
}
