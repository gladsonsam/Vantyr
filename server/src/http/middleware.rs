//! Cross-cutting HTTP middleware: HTTPS enforcement, static-asset cache headers,
//! request metrics, CORS and the WebSocket origin check.

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::{Extensions, HeaderMap, HeaderName, Method, StatusCode, Version};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tower_http::compression::predicate::{Predicate, SizeAbove};
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;

use crate::state::AppState;

/// Cache policy for the built dashboard:
/// - content-hashed bundles under `/assets/` never change, so they're cached forever (`immutable`);
/// - `index.html` (served directly and via the SPA fallback) must always revalidate — otherwise a
///   browser can keep an old `index.html` that points at bundle hashes the next deploy removed,
///   producing a blank page.
///
/// API/WS responses and handlers that set their own `Cache-Control` (app icons, screenshots) are
/// left untouched. A missing `/assets/*` file falls through to `index.html` (text/html); we detect
/// that and treat it as the HTML case rather than marking it immutable.
pub async fn set_static_cache_headers(req: Request<Body>, next: Next) -> Response {
    let is_asset_path = req.uri().path().starts_with("/assets/");
    let mut res = next.run(req).await;

    let is_html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));

    let headers = res.headers_mut();
    if is_asset_path && !is_html {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    } else if is_html && !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }

    res
}

/// Text worth compressing. An allow list, so the live screen, audio and downloads are passed on byte
/// for byte as they are produced and images are not compressed twice.
fn is_compressible(_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions) -> bool {
    const TYPES: [&str; 8] = [
        "application/json",
        "application/javascript",
        "application/manifest+json",
        "image/svg+xml",
        "text/css",
        "text/html",
        "text/javascript",
        "text/plain",
    ];
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|content_type| TYPES.iter().any(|t| content_type.starts_with(t)))
}

/// Compresses text responses. The dashboard's own files arrive here already compressed (see
/// `ServeDir::precompressed_br` in `app.rs`) and are left alone.
pub fn compression_layer() -> CompressionLayer<impl Predicate> {
    CompressionLayer::new().compress_when(SizeAbove::new(1024).and(is_compressible))
}

pub async fn record_http_metrics(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let start = Instant::now();
    let res = next.run(req).await;
    if let Some(ref m) = state.metrics {
        let status = res.status().as_u16().to_string();
        let elapsed = start.elapsed().as_secs_f64();
        m.http_duration_seconds
            .with_label_values(&[method.as_str()])
            .observe(elapsed);
        m.http_requests
            .with_label_values(&[method.as_str(), &status])
            .inc();
    }
    res
}

pub async fn require_https(State(enforce): State<bool>, req: Request, next: Next) -> Response {
    if !enforce {
        return next.run(req).await;
    }

    let path = req.uri().path();
    if matches!(path, "/healthz" | "/readyz" | "/metrics") {
        return next.run(req).await;
    }

    let forwarded_proto = req
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if forwarded_proto.eq_ignore_ascii_case("https") || forwarded_proto.eq_ignore_ascii_case("wss")
    {
        next.run(req).await
    } else {
        (
            StatusCode::UPGRADE_REQUIRED,
            "HTTPS required (set ENFORCE_HTTPS=false for local HTTP testing).",
        )
            .into_response()
    }
}

/// Origins that may open the cookie-authenticated WebSockets besides the dashboard's own address.
pub fn websocket_origins(
    cors: &[HeaderValue],
    public_base_url: Option<&str>,
) -> Arc<[url::Origin]> {
    cors.iter()
        .filter_map(|v| v.to_str().ok())
        .chain(public_base_url)
        .filter_map(web_origin)
        .collect()
}

fn web_origin(raw: &str) -> Option<url::Origin> {
    let url = url::Url::parse(raw).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin())
}

/// Refuse a WebSocket opened by another website. CORS and the CSRF token do not cover upgrades,
/// and the browser attaches the session cookie to them. Browsers always send `Origin`; a request
/// without one is not a browser and carries no ambient cookie.
pub async fn require_known_origin(
    State(allowed): State<Arc<[url::Origin]>>,
    req: Request,
    next: Next,
) -> Response {
    if origin_is_known(req.headers(), &allowed) {
        return next.run(req).await;
    }
    tracing::warn!(
        origin = ?req.headers().get(header::ORIGIN),
        host = ?req.headers().get(header::HOST),
        "refused a WebSocket from another website; set PUBLIC_BASE_URL if this is the dashboard"
    );
    (
        StatusCode::FORBIDDEN,
        "This website may not connect. Set PUBLIC_BASE_URL to the dashboard's address.",
    )
        .into_response()
}

fn origin_is_known(headers: &HeaderMap, allowed: &[url::Origin]) -> bool {
    let mut sent = headers.get_all(header::ORIGIN).iter();
    let Some(raw) = sent.next() else {
        return true;
    };
    if sent.next().is_some() {
        return false;
    }
    let Some(url) = raw.to_str().ok().and_then(|v| url::Url::parse(v).ok()) else {
        return false;
    };
    let origin = url.origin();
    if !origin.is_tuple() {
        return false;
    }
    // Same address as the page: compared with the page's scheme, since TLS may end at a proxy.
    let same_host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|host| web_origin(&format!("{}://{host}", url.scheme())))
        .is_some_and(|own| own == origin);
    same_host || allowed.contains(&origin)
}

/// Credentialed CORS for the configured origins; no CORS headers when there are none.
pub fn cors_layer(origins: Vec<HeaderValue>) -> CorsLayer {
    if origins.is_empty() {
        return CorsLayer::new();
    }

    CorsLayer::new()
        .allow_origin(origins)
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            HeaderName::from_static("x-csrf-token"),
        ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    #[test]
    fn websockets_open_only_from_the_dashboard_and_configured_origins() {
        let allowed = websocket_origins(
            &[HeaderValue::from_static("https://other.example")],
            Some("https://vantyr.example/"),
        );
        let known = |origin: Option<&str>, host: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().unwrap());
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            origin_is_known(&headers, &allowed)
        };
        assert!(known(None, "192.168.1.10:9000"));
        assert!(known(Some("http://192.168.1.10:9000"), "192.168.1.10:9000"));
        assert!(known(Some("https://home.example"), "HOME.example:443"));
        // A proxy that rewrites Host still works through PUBLIC_BASE_URL and CORS_ORIGINS.
        assert!(known(Some("https://vantyr.example"), "127.0.0.1:9000"));
        assert!(known(Some("https://other.example"), "127.0.0.1:9000"));

        for hostile in [
            "https://evil.example",
            "https://vantyr.example.evil.example",
            "http://vantyr.example",
            "https://vantyr.example:8443",
            "http://192.168.1.10:9001",
            "null",
            "file://",
        ] {
            assert!(!known(Some(hostile), "192.168.1.10:9000"), "{hostile}");
        }
    }

    async fn encoding_of(content_type: &'static str, bytes: usize) -> Option<String> {
        let app =
            Router::new()
                .route(
                    "/",
                    get(move || async move {
                        ([(header::CONTENT_TYPE, content_type)], "a".repeat(bytes))
                    }),
                )
                .layer(compression_layer());
        let request = Request::get("/")
            .header(header::ACCEPT_ENCODING, "gzip, br")
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        response
            .headers()
            .get(header::CONTENT_ENCODING)
            .map(|v| v.to_str().unwrap().to_owned())
    }

    #[tokio::test]
    async fn text_is_compressed_and_streams_are_not() {
        assert_eq!(
            encoding_of("application/json", 4096).await.as_deref(),
            Some("br")
        );
        for untouched in [
            "multipart/x-mixed-replace; boundary=mjpegframe",
            "application/vnd.vantyr.h264",
            "audio/pcm",
            "application/octet-stream",
            "text/event-stream",
            "image/jpeg",
        ] {
            assert_eq!(encoding_of(untouched, 4096).await, None, "{untouched}");
        }
        assert_eq!(encoding_of("application/json", 100).await, None);
    }
}
