//! Stateless Wi-Fi welcome entry for a fresh Docker installation. This process
//! has no AppState, database, credentials or device/trust authority. It shares
//! the app's canonical redirect builder, and never follows the destination.
use axum::{
    extract::{ConnectInfo, Path, Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use serde::Deserialize;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

struct Options {
    listen: SocketAddr,
    public_base_url: Option<String>,
}
impl Options {
    fn parse(listen: Option<&str>, origin: Option<&str>) -> anyhow::Result<Self> {
        let listen: SocketAddr = listen
            .unwrap_or("127.0.0.1:15355")
            .parse()
            .map_err(|_| anyhow::anyhow!("VANTYR_HOME_ENTRY_LISTEN must be a socket address"))?;
        anyhow::ensure!(listen.port() >= 1024 && (listen.ip().is_unspecified() || private_peer(listen.ip())),
            "Welcome entry requires an unprivileged loopback, private IPv4 or container listen address");
        let public_base_url = origin.filter(|s| !s.trim().is_empty());
        if public_base_url.is_some() {
            super::family_guest_entry::bootstrap_origin(public_base_url)
                .map_err(|_| anyhow::anyhow!("PUBLIC_BASE_URL must be an HTTPS origin without credentials, path, query or fragment"))?;
        }
        Ok(Self {
            listen,
            public_base_url: public_base_url.map(str::to_owned),
        })
    }
}
fn private_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|ip| ip.is_private() || ip.is_loopback())
        }
    }
}
async fn restrict(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    // Forwarded headers never establish a trusted peer on this plaintext entry.
    if !private_peer(peer.ip()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.method() != axum::http::Method::GET
        || request.uri().to_string().len() > 2048
        || !super::family_guest_entry::is_bootstrap_path(request.uri().path())
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}
#[derive(Deserialize)]
struct Hint {
    id: String,
}
async fn redirect(
    State(origin): State<Arc<Option<String>>>,
    Path(site): Path<String>,
    Query(hint): Query<Hint>,
) -> Response {
    if origin.is_none() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Family sign-in needs a secure app address",
        )
            .into_response();
    }
    super::family_guest_entry::bootstrap_redirect(origin.as_deref(), &site, &hint.id)
        .into_response()
}
fn router(origin: Option<String>) -> Router {
    Router::new()
        .route("/guest/s/{site}", get(redirect))
        .route("/guest/s/{site}/", get(redirect))
        .layer(middleware::from_fn(restrict))
        .with_state(Arc::new(origin))
}
pub(crate) async fn run_from_env() -> anyhow::Result<()> {
    let listen = std::env::var("VANTYR_HOME_ENTRY_LISTEN").ok();
    let origin = std::env::var("PUBLIC_BASE_URL").ok();
    let options = Options::parse(listen.as_deref(), origin.as_deref())?;
    let listener = tokio::net::TcpListener::bind(options.listen).await?;
    tracing::info!(listen = %listener.local_addr()?, "Wi-Fi welcome entry listening; no dashboard or credentials");
    axum::serve(
        listener,
        router(options.public_base_url).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(crate::shutdown_signal())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn welcome_entry_redirects_only_canonical_private_gets_without_authority() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(async move {
            axum::serve(
                listener,
                router(Some("https://home.example.test".into()))
                    .into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        let response=client.get(format!("http://{address}/guest/s/default/?id=AA%3ABB%3ACC%3ADD%3AEE%3AFF&url=https://untrusted.invalid"))
            .header("x-forwarded-for","203.0.113.1").send().await.unwrap();
        assert_eq!(response.status(), 303);
        assert_eq!(
            response.headers()["location"],
            "https://home.example.test/api/family/guest/default?id=aa%3Abb%3Acc%3Add%3Aee%3Aff"
        );
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        assert!(!response.headers().contains_key("set-cookie"));
        for path in [
            "/healthz",
            "/api/auth/config",
            "/api/family/guest/default",
            "/guest/s/default/nested",
            "/guest/s/%64efault",
        ] {
            assert_eq!(
                client
                    .get(format!("http://{address}{path}"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                404,
                "{path}"
            );
        }
        assert_eq!(
            client
                .post(format!(
                    "http://{address}/guest/s/default?id=aa:bb:cc:dd:ee:ff"
                ))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(
            client
                .head(format!(
                    "http://{address}/guest/s/default?id=aa:bb:cc:dd:ee:ff"
                ))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert!(!private_peer("203.0.113.20".parse().unwrap()));
        assert!(private_peer("::ffff:10.77.0.54".parse().unwrap()));
        let unavailable = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = unavailable.local_addr().unwrap();
        tasks.spawn(async move {
            axum::serve(
                unavailable,
                router(None).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        assert_eq!(
            client
                .get(format!(
                    "http://{address}/guest/s/default?id=aa:bb:cc:dd:ee:ff"
                ))
                .send()
                .await
                .unwrap()
                .status(),
            503
        );
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }
    #[test]
    fn welcome_configuration_keeps_https_and_unprivileged_bind_requirements() {
        assert!(Options::parse(None, None).is_ok());
        assert!(Options::parse(Some("0.0.0.0:15355"), Some("https://home.example.test")).is_ok());
        for address in [
            "0.0.0.0:80",
            "127.0.0.1:0",
            "203.0.113.1:15355",
            "hostname:15355",
        ] {
            assert!(Options::parse(Some(address), None).is_err());
        }
        for origin in [
            "http://home.example.test",
            "https://user:secret@home.example.test",
            "https://home.example.test/path",
            "https://home.example.test?token=private",
            "https://home.example.test/#private",
        ] {
            assert!(Options::parse(None, Some(origin)).is_err());
        }
    }
}
