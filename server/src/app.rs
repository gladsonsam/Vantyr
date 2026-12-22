//! HTTP router assembly: routes, rate limits, and the middleware stack.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderName;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{
    middleware::{from_fn, from_fn_with_state},
    Router,
};
use tower_governor::governor::GovernorConfigBuilder;
use tower_governor::GovernorLayer;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;
use tracing::info;

use crate::config::ServerConfig;
use crate::error::ApiError;
use crate::http::middleware;
use crate::http::trusted_proxy::TrustedIpKeyExtractor;
use crate::platform::metrics;
use crate::state::AppState;
use crate::{auth, integration};

/// Apply the dashboard API rate limit to `routes`.
///
/// `API_RATE_LIMIT_PER_SECOND=n` is documented as *n requests per second* per client
/// IP. `tower_governor`'s `per_second(seconds)` is the interval in **seconds for one
/// replenished token**, so passing `n` there makes the budget replenish every `n`
/// seconds (0.1 req/s for `n = 10`) instead of `n` times per second. Keep the same
/// governor and just hand it an explicit `1/n`-second `period`, which is the correct
/// unit for the documented rate. Everything else (off/default, clamp, burst formula,
/// trusted-proxy key extraction) is preserved verbatim.
fn with_api_rate_limit<S>(
    routes: Router<S>,
    per_second: u64,
    ip_key_extractor: TrustedIpKeyExtractor,
) -> anyhow::Result<Router<S>>
where
    S: Clone + Send + Sync + 'static,
{
    if per_second == 0 {
        return Ok(routes);
    }
    let n = per_second.clamp(1, 500);
    let burst_u = (n * 2).min(1000).max(n).min(u64::from(u32::MAX)) as u32;
    // Period is "time to replenish one token": n req/s => one token every 1/n s.
    // Integer nanos avoids a float in the hot path; n >= 1 so this never divides by zero.
    let period = Duration::from_nanos(1_000_000_000 / n);
    let governor_conf = std::sync::Arc::new(
        GovernorConfigBuilder::default()
            .period(period)
            .burst_size(burst_u)
            .key_extractor(ip_key_extractor)
            .finish()
            .ok_or_else(|| anyhow::anyhow!("Invalid governor config for API"))?,
    );
    info!("API rate limit: {} req/s (burst {})", n, burst_u);
    Ok(routes.layer(GovernorLayer::new(governor_conf)))
}

/// Build the full application router. `cfg` supplies the HTTP-only knobs (static
/// dir, rate limit, CORS, HTTPS enforcement); everything else comes from `state`.
pub fn router(state: Arc<AppState>, cfg: &ServerConfig) -> anyhow::Result<Router> {
    let static_dir = cfg.static_dir.clone();

    let health_routes = Router::new()
        .route("/healthz", get(|| async { (StatusCode::OK, "ok") }))
        .route("/readyz", get(readiness))
        .with_state(state.clone());

    let metrics_routes = if state.metrics.is_some() {
        Router::new()
            .route(
                "/metrics",
                get(|State(s): State<Arc<AppState>>| async move {
                    let Some(m) = s.metrics.clone() else {
                        return StatusCode::NOT_FOUND.into_response();
                    };
                    metrics::metrics_endpoint(m).into_response()
                }),
            )
            .with_state(state.clone())
    } else {
        Router::new()
    };

    let auth_routes = auth::public_routes();

    let integration_routes = Router::new()
        .route(
            "/api/integration/agents/live",
            get(integration::agents_live),
        )
        .with_state(state.clone());

    let ip_key_extractor = TrustedIpKeyExtractor(state.settings.trusted_proxies.clone());

    let enroll_routes = crate::agents::enrollment::public_routes()
        .layer(GovernorLayer::new(std::sync::Arc::new(
            GovernorConfigBuilder::default()
                // Short 6-digit codes: keep enroll attempts expensive to brute-force per IP.
                .per_second(1)
                .burst_size(8)
                .key_extractor(ip_key_extractor.clone())
                .finish()
                .ok_or_else(|| anyhow::anyhow!("Invalid governor config for enroll"))?,
        )))
        .with_state(state.clone());

    let api_inner = with_api_rate_limit(
        api_routes(),
        cfg.api_rate_limit_per_second,
        ip_key_extractor.clone(),
    )?;

    let protected = Router::new()
        .merge(crate::viewer::routes())
        .nest("/api", api_inner)
        .route_layer(from_fn_with_state(state.clone(), auth::require_auth));

    let index_path = format!("{static_dir}/index.html");

    let x_request_id = HeaderName::from_static("x-request-id");

    let app = Router::new()
        .merge(crate::agent_ws::routes())
        .merge(health_routes)
        .merge(metrics_routes)
        .merge(auth_routes)
        .merge(integration_routes)
        .merge(enroll_routes)
        // Bearer-authenticated gateway worker heartbeat: outside /api, so no
        // dashboard cookie or CSRF layer applies to it.
        .merge(crate::network::worker_routes())
        .merge(crate::network::proxy_worker_routes())
        .merge(crate::network::device_routes())
        .merge(crate::network::family_routes())
        .merge(protected)
        // SPA fallback: any path that isn't an API/WS route or a real file under `static_dir`
        // serves `index.html`, so client-side routes (`/agents/:id`, `/logs`, `/rules`,
        // `/groups`, `/users`, …) deep-link with HTTP200. API misses retain
        // their separate JSON404 handler above.
        .fallback_service(
            // The build leaves a `.br` and `.gz` next to every text file; without them the plain
            // file is served and compressed on the way out.
            ServeDir::new(&static_dir)
                .append_index_html_on_directories(true)
                .precompressed_br()
                .precompressed_gzip()
                .fallback(
                    ServeFile::new(index_path)
                        .precompressed_br()
                        .precompressed_gzip(),
                ),
        )
        .layer(middleware::compression_layer())
        .layer(from_fn(middleware::set_static_cache_headers))
        .layer(from_fn_with_state(
            state.clone(),
            middleware::record_http_metrics,
        ))
        .layer(
            TraceLayer::new_for_http().make_span_with(|req: &Request<Body>| {
                let rid = req
                    .headers()
                    .get("x-request-id")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("-");
                tracing::info_span!(
                    "request",
                    request_id = %rid,
                    method = %req.method(),
                    path = %req.uri().path()
                )
            }),
        )
        .layer(PropagateRequestIdLayer::new(x_request_id.clone()))
        .layer(SetRequestIdLayer::new(x_request_id, MakeRequestUuid))
        .layer(middleware::cors_layer(cfg.cors_origins.clone()))
        .layer(from_fn_with_state(
            cfg.enforce_https,
            middleware::require_https,
        ))
        .with_state(state);

    Ok(app)
}

/// The authenticated dashboard API, nested under `/api`. Each feature contributes its routes.
pub(crate) fn api_routes() -> Router<Arc<AppState>> {
    Router::new()
        .merge(crate::agents::routes())
        .merge(crate::control::routes())
        .merge(integration::routes())
        .merge(crate::notify::routes())
        .merge(crate::network::routes())
        .merge(auth::routes())
        .merge(crate::platform::routes())
        .merge(crate::policy::routes())
        .merge(crate::recall::routes())
        .merge(crate::scripts::routes())
        .merge(crate::web_activity::routes())
        .fallback(api_not_found)
}

/// Unknown `/api/*` paths return a JSON 404 instead of falling through to the SPA fallback
/// (which would serve `index.html` with a `200`, breaking the dashboard's JSON `fetch` clients).
async fn api_not_found() -> ApiError {
    ApiError::not_found("Unknown API endpoint")
}

async fn readiness(State(s): State<Arc<AppState>>) -> impl IntoResponse {
    if crate::db::ping(&s.db).await {
        (StatusCode::OK, "ready")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "not ready")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::trusted_proxy::TrustedProxies;
    use std::net::{IpAddr, SocketAddr};

    /// Bring up a real HTTP server whose only route is wrapped by the *production*
    /// `with_api_rate_limit` seam. Driving it over TCP (rather than asserting on the
    /// builder arithmetic) exercises the actual governor middleware: ConnectInfo is
    /// supplied by `axum::serve` from the TCP peer, so per-IP keys and 429s are real.
    struct ProbeServer(tokio::task::JoinHandle<()>);
    impl Drop for ProbeServer {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    async fn spawn_rate_limited(n: u64, trusted: TrustedProxies) -> (String, ProbeServer) {
        let extractor = TrustedIpKeyExtractor(Arc::new(trusted));
        let app = with_api_rate_limit(
            Router::new().route("/probe", get(|| async { StatusCode::OK })),
            n,
            extractor,
        )
        .expect("valid production rate limit config");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind probe listener");
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("probe server");
        });
        (format!("http://{addr}/probe"), ProbeServer(task))
    }

    /// A client pinned to a distinct loopback source IP, so the server sees a
    /// different `ConnectInfo` peer for each one.
    fn client_from(ip: &str) -> reqwest::Client {
        reqwest::Client::builder()
            .local_address(ip.parse::<IpAddr>().unwrap())
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap()
    }

    async fn status(client: &reqwest::Client, url: &str) -> StatusCode {
        client.get(url).send().await.unwrap().status()
    }

    /// Fire `count` requests concurrently (so replenishment can't slip into the
    /// burst window) and return their statuses.
    async fn concurrent_statuses(
        client: &reqwest::Client,
        url: &str,
        count: usize,
    ) -> Vec<StatusCode> {
        futures_util::future::join_all((0..count).map(|_| client.get(url).send()))
            .await
            .into_iter()
            .map(|r| r.unwrap().status())
            .collect()
    }

    #[sqlx::test(migrations = false)]
    async fn readiness_is_ok_when_the_database_is_reachable(pool: sqlx::PgPool) {
        let state = Arc::new(AppState::new(
            pool,
            crate::state::Settings::for_tests(),
            None,
            crate::notify::NotifyHub::new(vec![]),
        ));
        let response = readiness(State(state)).await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }

    /// `n = 2` means 2 req/s with burst `n * 2 = 4`: four requests are admitted and
    /// the fifth is rejected. Under the old `.per_second(2)` (one token every 2s)
    /// the burst formula was the same, so this alone guards the config seam is live.
    #[tokio::test]
    async fn api_rate_limit_enforces_configured_budget_and_burst() {
        let (url, _url_server) = spawn_rate_limited(2, TrustedProxies::default()).await;
        let client = client_from("127.0.0.2");
        let admitted = concurrent_statuses(&client, &url, 4).await;
        assert!(
            admitted.iter().all(|s| *s == StatusCode::OK),
            "first four requests should be admitted: {admitted:?}"
        );
        assert_eq!(status(&client, &url).await, StatusCode::TOO_MANY_REQUESTS);
    }

    /// Off/default (`0`) leaves the router unthrottled. Twenty concurrent requests
    /// must all pass; a leaked limiter with the same burst would reject most of them.
    #[tokio::test]
    async fn api_rate_limit_zero_disables_the_limiter() {
        let (url, _url_server) = spawn_rate_limited(0, TrustedProxies::default()).await;
        let client = client_from("127.0.0.3");
        let statuses = concurrent_statuses(&client, &url, 20).await;
        assert!(
            statuses.iter().all(|s| *s == StatusCode::OK),
            "rate limit 0 must disable throttling: {statuses:?}"
        );
    }

    /// Direct peers get independent buckets; an untrusted peer cannot spoof
    /// `X-Forwarded-For` to escape its own bucket; a trusted proxy's forwarded IP
    /// becomes the key (so the same forwarded client shares a bucket across proxies,
    /// and a different forwarded client gets a fresh one).
    #[tokio::test]
    async fn api_rate_limit_separates_peers_and_keeps_trusted_forwarding_semantics() {
        // No trusted proxies: the key is the direct TCP peer.
        let (plain, _plain_server) = spawn_rate_limited(2, TrustedProxies::default()).await;
        let a = client_from("127.0.0.4");
        let b = client_from("127.0.0.5");
        assert!(concurrent_statuses(&a, &plain, 4)
            .await
            .iter()
            .all(|s| *s == StatusCode::OK));
        assert_eq!(status(&a, &plain).await, StatusCode::TOO_MANY_REQUESTS);
        // A different direct peer has its own budget.
        assert_eq!(status(&b, &plain).await, StatusCode::OK);
        // Spoofing XFF from the exhausted untrusted peer does not open a new bucket.
        let spoofed = a
            .get(&plain)
            .header("x-forwarded-for", "203.0.113.1")
            .send()
            .await
            .unwrap();
        assert_eq!(spoofed.status(), StatusCode::TOO_MANY_REQUESTS);

        // Trusted proxies: X-Forwarded-For decides the key, not the TCP peer.
        let (trusted, invalid) = TrustedProxies::parse_list("127.0.0.0/8");
        assert!(invalid.is_empty());
        let (forwarded, _forwarded_server) = spawn_rate_limited(2, trusted).await;
        let c = client_from("127.0.0.6");
        let d = client_from("127.0.0.7");
        let admitted = futures_util::future::join_all((0..4).map(|_| {
            c.get(&forwarded)
                .header("x-forwarded-for", "203.0.113.10")
                .send()
        }))
        .await
        .into_iter()
        .map(|r| r.unwrap().status())
        .collect::<Vec<_>>();
        assert!(
            admitted.iter().all(|s| *s == StatusCode::OK),
            "trusted forwarded burst should be admitted: {admitted:?}"
        );
        assert_eq!(
            c.get(&forwarded)
                .header("x-forwarded-for", "203.0.113.10")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        // Same forwarded identity through a different trusted peer shares the bucket.
        assert_eq!(
            d.get(&forwarded)
                .header("x-forwarded-for", "203.0.113.10")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        // A different forwarded identity is a different client and starts fresh.
        assert_eq!(
            d.get(&forwarded)
                .header("x-forwarded-for", "203.0.113.11")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }

    /// The core regression: `n = 4` must replenish a token after ~1/4 s (250 ms),
    /// not after 4 s. Exhaust the bucket, observe a 429, wait 750 ms (generously
    /// above 250 ms but far below the old 4 s) and require a 200. Under the old
    /// `.per_second(4)` the request after the wait would still be a 429.
    #[tokio::test]
    async fn api_rate_limit_replenishes_at_one_over_n_not_n_seconds() {
        let (url, _url_server) = spawn_rate_limited(4, TrustedProxies::default()).await;
        let client = client_from("127.0.0.8");

        // Burst is n * 2 = 8. The bounded follow-up loop tolerates a token
        // replenishing while the concurrent burst is in flight on a slow runner
        // without weakening the 429-then-200 assertion below.
        let admitted = concurrent_statuses(&client, &url, 8).await;
        assert!(
            admitted.iter().all(|s| *s == StatusCode::OK),
            "burst of 8 should be admitted: {admitted:?}"
        );
        let mut rejected = false;
        for _ in 0..8 {
            if status(&client, &url).await == StatusCode::TOO_MANY_REQUESTS {
                rejected = true;
                break;
            }
        }
        assert!(rejected, "the exhausted bucket must reject requests");

        tokio::time::sleep(Duration::from_millis(750)).await;
        assert_eq!(
            status(&client, &url).await,
            StatusCode::OK,
            "a token must be back after ~1/n second, not n seconds"
        );
    }
}
