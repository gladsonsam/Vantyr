//! Bounded HTTP adapter for the maintained oauth2/openidconnect clients.
//! No redirects, ambient proxies, token bodies or provider error text in errors.
use oauth2::{HttpRequest, HttpResponse};

const MAX_BODY: usize = 1024 * 1024;
#[derive(Debug)]
pub enum HttpError {
    Transport,
    TooLarge,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Transport => "OIDC transport unavailable",
            Self::TooLarge => "OIDC response exceeds its size limit",
        })
    }
}
impl std::error::Error for HttpError {}

pub async fn async_http_client(req: HttpRequest) -> Result<HttpResponse, HttpError> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| HttpError::Transport)?;
    let mut request = client.request(req.method().clone(), req.uri().to_string());
    for (name, value) in req.headers() {
        request = request.header(name, value);
    }
    if !req.body().is_empty() {
        request = request.body(req.body().clone());
    }
    let mut response = request.send().await.map_err(|_| HttpError::Transport)?;
    if response
        .content_length()
        .is_some_and(|len| len > MAX_BODY as u64)
    {
        return Err(HttpError::TooLarge);
    }
    let status = response.status();
    let headers = response.headers().clone();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| HttpError::Transport)? {
        if body.len().saturating_add(chunk.len()) > MAX_BODY {
            return Err(HttpError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    let mut out = axum::http::Response::builder().status(status);
    if let Some(target) = out.headers_mut() {
        for (key, value) in &headers {
            target.insert(key, value.clone());
        }
    }
    out.body(body).map_err(|_| HttpError::Transport)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn oidc_http_keeps_redirects_and_oversized_bodies_bounded() {
        use axum::{routing::get, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let followed = Arc::new(AtomicUsize::new(0));
        let observed = followed.clone();
        let app = Router::new()
            .route(
                "/redirect",
                get(|| async {
                    (
                        axum::http::StatusCode::FOUND,
                        [("location", "/target")],
                        "redirect",
                    )
                }),
            )
            .route(
                "/target",
                get(move || {
                    let observed = observed.clone();
                    async move {
                        observed.fetch_add(1, Ordering::SeqCst);
                        "must not follow"
                    }
                }),
            )
            .route("/large", get(|| async { vec![b'x'; MAX_BODY + 1] }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        struct Stop(tokio::task::JoinHandle<()>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let _stop = Stop(task);
        let request = |path: &str| {
            axum::http::Request::builder()
                .uri(format!("http://{addr}{path}"))
                .body(Vec::new())
                .unwrap()
        };
        assert_eq!(
            async_http_client(request("/redirect"))
                .await
                .unwrap()
                .status(),
            axum::http::StatusCode::FOUND
        );
        assert_eq!(followed.load(Ordering::SeqCst), 0);
        assert!(matches!(
            async_http_client(request("/large")).await,
            Err(HttpError::TooLarge)
        ));
    }
}
