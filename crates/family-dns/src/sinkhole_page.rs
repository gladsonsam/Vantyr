//! Bounded, worker-owned fixed block-page HTTP listener.
//!
//! This is deliberately a thin, independent transport. It takes no snapshot,
//! consults no policy, Host, path, query, Referer, Cookie or Authorization, and
//! performs no device or reason lookup. Every accepted request produces the
//! same neutral built-in page; no request data is logged, reflected, stored or
//! attributed. There is no request-tracing middleware and no custom HTTP
//! parser: the maintained hyper `http1` server builder and `hyper-util`
//! `TokioIo` adapter do all wire work.
//!
//! Deployment limit: a browser only sees this page when an operator has
//! separately configured sinkhole answers that point to an address this
//! listener actually serves, and the browser then makes a plain HTTP request
//! to port 80. Enabling the listener publishes no address, rewrites no DNS
//! answer and never switches deny mode. A high-port bind reached directly is
//! just a page fetch, not browser interception. There is no TLS, no HSTS and
//! no certificate bypass; an HTTPS request to the original hostname still
//! fails exactly as it did before this listener existed.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderValue, CONTENT_LENGTH, TRANSFER_ENCODING};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::runtime::SnapshotHandle;

/// Total request-head bytes (request line plus headers), bounded by the
/// maintained hyper builder before any service is called.
pub(crate) const MAX_HEADER_BYTES: usize = 8 * 1024;
/// Header field count, bounded by the same builder.
pub(crate) const MAX_HEADERS: usize = 32;
/// URI bytes accepted by the fixed service. Longer targets get a fixed error.
pub(crate) const MAX_URI_BYTES: usize = 2 * 1024;

const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 32;

/// The ONE trusted shell: fixed document, fixed CSS and fixed headers. No
/// substitution, no hostname, no reason, no device identity and no request
/// byte ever enters it. The only variable part is one already-validated
/// snippet concatenated verbatim between these two halves.
const PAGE_SHELL_PREFIX: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>Access blocked</title>\
<style>body{margin:0;background:#f4f4f1;color:#202020;font:16px/1.5 system-ui,sans-serif}\
main{max-width:34rem;margin:14vh auto;padding:2rem;background:#fff;border:1px solid #d8d8d4;border-radius:8px}\
h1{font-size:1.25rem;margin:0 0 .75rem}p{margin:0}</style></head>\
<body><main>";
const PAGE_SHELL_SUFFIX: &str = "</main></body></html>";

/// The single built-in snippet. Its concatenation with the shell is exactly
/// the original fixed neutral page, byte for byte; it is the only source of
/// the built-in text in this crate.
const BUILTIN_SNIPPET: &str =
    "<h1>Access blocked</h1><p>This request was blocked by the network policy.</p>";

/// Pure concatenation of one trusted shell and one already-validated snippet.
/// The caller validates managed content with the shared canonical policy before
/// calling this; no request data, variable or sanitization happens here.
pub(crate) fn render_block_page(validated_snippet: Option<&str>) -> Arc<[u8]> {
    let snippet = validated_snippet.unwrap_or(BUILTIN_SNIPPET);
    let mut bytes =
        Vec::with_capacity(PAGE_SHELL_PREFIX.len() + snippet.len() + PAGE_SHELL_SUFFIX.len());
    bytes.extend_from_slice(PAGE_SHELL_PREFIX.as_bytes());
    bytes.extend_from_slice(snippet.as_bytes());
    bytes.extend_from_slice(PAGE_SHELL_SUFFIX.as_bytes());
    Arc::from(bytes)
}

/// The worker handle is owned by `DnsServer`. Its task accepts at most
/// `MAX_CONNECTIONS` concurrent connections, each serving exactly one request
/// with a hard deadline. Explicit stop cancels and joins every task; Drop
/// requests cancellation without waiting for completion.
pub(crate) struct SinkholePageListener {
    cancel: CancellationToken,
    bound: SocketAddr,
    task: Mutex<Option<JoinHandle<()>>>,
}

// The async mutex serializes shutdown callers through the completed join. It
// is never used on the request path.
impl SinkholePageListener {
    /// Bind the TCP socket exactly once, before any task is published. The
    /// caller must check the returned ACTUAL address against the duplicate and
    /// upstream-loop guards before calling `start`.
    pub(crate) async fn bind(addr: SocketAddr) -> Result<(TcpListener, SocketAddr)> {
        let listener = TcpListener::bind(addr).await?;
        let bound = listener.local_addr()?;
        Ok((listener, bound))
    }

    /// Publish the accept task for an already-bound listener. No bind happens
    /// here, so a rejected startup cannot leave a half-started page socket.
    /// The existing snapshot handle is shared with the DNS handler: each page
    /// request clones one immutable body Arc from it under a brief read lock.
    pub(crate) fn start(listener: TcpListener, bound: SocketAddr, current: SnapshotHandle) -> Self {
        let cancel = CancellationToken::new();
        let token = cancel.child_token();
        let task = tokio::spawn(accept_loop(listener, token, current));
        Self {
            cancel,
            bound,
            task: Mutex::new(Some(task)),
        }
    }

    /// The address the OS actually assigned at the successful bind (it may be
    /// an ephemeral port from a port-zero test config).
    pub(crate) fn bound_addr(&self) -> SocketAddr {
        self.bound
    }

    /// Cancel the accept loop, which aborts and drains every in-flight
    /// connection, then join the task. Idempotent for shared-callers.
    pub(crate) async fn stop(&self) {
        self.cancel.cancel();
        let mut task = self.task.lock().await;
        if let Some(handle) = task.as_mut() {
            let _ = handle.await;
        }
        *task = None;
    }
}

impl Drop for SinkholePageListener {
    fn drop(&mut self) {
        // A server dropped without an explicit stop must not leave a page
        // socket serving in the background.
        self.cancel.cancel();
    }
}

/// Accept backpressure: a permit is taken BEFORE accepting, so no more than
/// `MAX_CONNECTIONS` sockets are ever admitted, and each task owns one permit
/// for its whole bounded lifetime.
async fn accept_loop(listener: TcpListener, cancel: CancellationToken, current: SnapshotHandle) {
    let semaphore = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        let permit = tokio::select! {
            _ = cancel.cancelled() => break,
            acquired = semaphore.clone().acquire_owned() => match acquired {
                Ok(permit) => permit,
                Err(_) => break,
            },
        };
        let stream = tokio::select! {
            _ = cancel.cancelled() => {
                drop(permit);
                break;
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _peer)) => stream,
                // A transient accept error must not consume a connection slot
                // or end the listener. No peer data is inspected or logged.
                Err(_) => {
                    drop(permit);
                    continue;
                }
            },
        };
        connections.spawn(serve_one(stream, permit, current.clone()));
        // Reap completed tasks so the JoinSet stays bounded by the semaphore.
        while connections.try_join_next().is_some() {}
    }
    connections.abort_all();
    while connections.join_next().await.is_some() {}
}

async fn serve_one(stream: TcpStream, _permit: OwnedSemaphorePermit, current: SnapshotHandle) {
    let io = TokioIo::new(stream);
    let service = service_fn(move |request| page_service(request, current.clone()));
    let mut builder = http1::Builder::new();
    builder
        .max_headers(MAX_HEADERS)
        .max_buf_size(MAX_HEADER_BYTES)
        // hyper's header timeout needs an explicit maintained timer adapter;
        // without one it panics before the service is ever called.
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_READ_TIMEOUT)
        // One request per connection: no pipelining, no idle keep-alive.
        .keep_alive(false);
    let connection = builder.serve_connection(io, service);
    // Total connection deadline. Dropping the future on timeout closes the
    // socket without reading or draining any remaining request bytes.
    let _ = tokio::time::timeout(CONNECTION_TIMEOUT, connection).await;
}

/// Fixed response used for every outcome. `with_body` is false for HEAD: the
/// entity is omitted but the same Content-Length is advertised, as HTTP
/// requires. The one page-body Arc cloned by the service supplies both the
/// advertised length and the entity, so a concurrent commit cannot make them
/// disagree. No header here is derived from the request.
fn fixed_response(
    status: StatusCode,
    with_body: bool,
    page_body: &Arc<[u8]>,
) -> Response<Full<Bytes>> {
    let body = if with_body {
        Bytes::copy_from_slice(page_body.as_ref())
    } else {
        Bytes::new()
    };
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    if status == StatusCode::METHOD_NOT_ALLOWED {
        headers.insert(hyper::header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    }
    headers.insert(
        hyper::header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(CONTENT_LENGTH, HeaderValue::from(page_body.len() as u64));
    headers.insert(
        hyper::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    headers.insert(
        hyper::header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        hyper::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        hyper::header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "sandbox; default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'",
        ),
    );
    response
}

/// One fixed error category for every rejected request. Nothing from the
/// request is included: no Host, path, query, header value or peer address.
fn fixed_error(page_body: &Arc<[u8]>) -> Response<Full<Bytes>> {
    fixed_response(StatusCode::BAD_REQUEST, true, page_body)
}

async fn page_service(
    request: Request<Incoming>,
    current: SnapshotHandle,
) -> Result<Response<Full<Bytes>>, Infallible> {
    // Clone ONE immutable page body from the active snapshot under a brief read
    // lock. The same Arc backs Content-Length and the entity for this request,
    // even if a commit swaps the snapshot while the response is being built.
    let page_body = {
        let snapshot = current
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&snapshot.block_page_body)
    };
    // Body-framed requests are refused before the body is polled or drained.
    // A declared length of zero carries no body, so it is not body-framing and
    // is allowed through to the fixed method decision.
    let headers = request.headers();
    if headers.contains_key(TRANSFER_ENCODING)
        || headers
            .get(CONTENT_LENGTH)
            .is_some_and(|value| value.as_bytes() != b"0")
    {
        return Ok(fixed_error(&page_body));
    }
    // Length only. The value is never returned, echoed or logged.
    if request.uri().to_string().len() > MAX_URI_BYTES {
        return Ok(fixed_error(&page_body));
    }
    let method = request.method().clone();
    let status = if method == Method::GET || method == Method::HEAD {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::METHOD_NOT_ALLOWED
    };
    Ok(fixed_response(status, method != Method::HEAD, &page_body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_is_a_pure_concatenation_of_one_shell_and_one_snippet() {
        // The caller validates managed content before rendering. The render
        // itself adds no substitution, sanitization or request-derived byte.
        let snippet = "<p>Operator &amp; approved</p>";
        let rendered = render_block_page(Some(snippet));
        let expected = format!("{PAGE_SHELL_PREFIX}{snippet}{PAGE_SHELL_SUFFIX}");
        assert_eq!(rendered.as_ref(), expected.as_bytes());
        assert!(String::from_utf8_lossy(rendered.as_ref()).contains("Operator &amp; approved"));

        // None selects exactly the built-in snippet in the same fixed shell.
        let builtin = render_block_page(None);
        let expected_builtin = format!("{PAGE_SHELL_PREFIX}{BUILTIN_SNIPPET}{PAGE_SHELL_SUFFIX}");
        assert_eq!(builtin.as_ref(), expected_builtin.as_bytes());
        assert!(String::from_utf8_lossy(builtin.as_ref())
            .contains("This request was blocked by the network policy."));
    }

    #[tokio::test]
    async fn concurrent_stop_callers_wait_for_the_same_task() {
        let (release, finished) = tokio::sync::oneshot::channel();
        let page = Arc::new(SinkholePageListener {
            cancel: CancellationToken::new(),
            bound: "127.0.0.1:0".parse().unwrap(),
            task: Mutex::new(Some(tokio::spawn(async move {
                let _ = finished.await;
            }))),
        });
        let first_page = Arc::clone(&page);
        let mut first = tokio::spawn(async move { first_page.stop().await });
        page.cancel.cancelled().await;
        let second_page = Arc::clone(&page);
        let mut second = tokio::spawn(async move { second_page.stop().await });
        // Neither caller may report completion before the accept task exits.
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut first)
            .await
            .is_err());
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut second)
            .await
            .is_err());
        // Cancelling one waiter must not detach the task from the other one.
        first.abort();
        let _ = first.await;
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut second)
            .await
            .is_err());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .unwrap()
            .unwrap();
    }
}
