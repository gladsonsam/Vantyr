//! HTTP request validation around Hickory's maintained HTTP/3 transport.
//!
//! The pinned server adapter discards request headers. This adapter instead
//! uses Hickory's public HTTP verifier before passing bytes to the very same
//! filtering handler as the other DNS transports. It owns every connection task;
//! shutdown cancels in-flight reads and joins them before dropping the socket.
use std::{net::SocketAddr, sync::Arc, time::Duration};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use bytes::{Buf, Bytes};
use h3::server::RequestStream;
use h3_quinn::BidiStream;
use hickory_server::{
    net::{
        h3::h3_server::{H3Connection, H3Server},
        http::{self as dns_http, Version},
        runtime::TokioTime,
        xfer::Protocol,
        NetError,
    },
    proto::{rr::Record, serialize::binary::BinEncoder},
    server::{Request, RequestHandler, ResponseHandler, ResponseInfo},
    zone_handler::MessageResponse,
};
use tokio::{sync::Mutex, task::JoinSet};
use tokio_util::sync::CancellationToken;

use crate::handler::FilteringHandler;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 128;
const MAX_REQUESTS: usize = 100;
const MAX_MESSAGE: usize = u16::MAX as usize;
type Stream = RequestStream<BidiStream<Bytes>, Bytes>;

pub(crate) async fn serve(
    mut server: H3Server,
    hostname: String,
    handler: FilteringHandler,
    shutdown: CancellationToken,
) {
    let handler = Arc::new(handler);
    let hostname: Arc<str> = hostname.into();
    let mut tasks = JoinSet::new();
    loop {
        // Do not accept more connections until a bounded slot becomes free.
        if tasks.len() == MAX_CONNECTIONS {
            if shutdown
                .run_until_cancelled(tasks.join_next())
                .await
                .is_none()
            {
                break;
            }
            continue;
        }
        let Some(result) = shutdown.run_until_cancelled(server.accept()).await else {
            break;
        };
        match result {
            Ok(Some((connection, source))) => {
                if source.port() == 0 || source.ip().is_unspecified() || source.ip().is_multicast()
                {
                    continue;
                }
                let handler = handler.clone();
                let hostname = hostname.clone();
                let cancel = shutdown.clone();
                tasks.spawn(async move {
                    let _ = cancel
                        .run_until_cancelled(serve_connection(
                            connection, source, &hostname, &handler,
                        ))
                        .await;
                });
            }
            Ok(None) => break,
            Err(error) => tracing::debug!(%error, "HTTP/3 connection rejected"),
        }
        while tasks.try_join_next().is_some() {}
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

async fn serve_connection(
    mut connection: H3Connection,
    source: SocketAddr,
    hostname: &str,
    handler: &FilteringHandler,
) -> Result<(), NetError> {
    for _ in 0..MAX_REQUESTS {
        let Some(result) = tokio::time::timeout(TIMEOUT, connection.accept())
            .await
            .map_err(|_| NetError::from("HTTP/3 request timed out"))?
        else {
            break;
        };
        let (request, mut stream) = result?;
        // Validation, body reads, DNS resolution and response writes all have
        // one deadline. Sequential requests bound per-connection DNS work.
        tokio::time::timeout(TIMEOUT, async {
            let body = match message(&request, &mut stream, hostname).await {
                Ok(body) => body,
                Err(_) => {
                    let response = http::Response::builder()
                        .status(400)
                        .body(())
                        .map_err(|e| NetError::from(e.to_string()))?;
                    stream.send_response(response).await?;
                    stream.finish().await?;
                    return Ok::<(), NetError>(());
                }
            };
            let request = match Request::from_bytes(body, source, Protocol::H3) {
                Ok(request) => request,
                Err(_) => {
                    stream
                        .send_response(
                            http::Response::builder()
                                .status(400)
                                .body(())
                                .map_err(|e| NetError::from(e.to_string()))?,
                        )
                        .await?;
                    stream.finish().await?;
                    return Ok(());
                }
            };
            handler
                .handle_request::<_, TokioTime>(&request, Responder(Arc::new(Mutex::new(stream))))
                .await;
            Ok(())
        })
        .await
        .map_err(|_| NetError::from("HTTP/3 request timed out"))??;
    }
    connection.shutdown().await
}

async fn message(
    request: &http::Request<()>,
    stream: &mut Stream,
    hostname: &str,
) -> Result<Vec<u8>, NetError> {
    dns_http::verify(Version::Http3, Some(hostname), "/dns-query", request)?;
    let content_length = request
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or_else(|| NetError::from("invalid content length"))
        })
        .transpose()?;
    if content_length.is_some_and(|length| length > MAX_MESSAGE) {
        return Err(NetError::RequestTooLarge);
    }
    let mut body = Vec::new();
    while let Some(mut chunk) = stream.recv_data().await? {
        if chunk.remaining() > MAX_MESSAGE - body.len() {
            return Err(NetError::RequestTooLarge);
        }
        let length = chunk.remaining();
        body.extend_from_slice(&chunk.copy_to_bytes(length));
    }
    if content_length.is_some_and(|length| length != body.len()) {
        return Err(NetError::from("content length does not match body"));
    }
    if request.method() == http::Method::GET {
        if !body.is_empty() {
            return Err(NetError::from("GET body is not supported"));
        }
        return get_message(request.uri());
    }
    Ok(body)
}

fn get_message(uri: &http::Uri) -> Result<Vec<u8>, NetError> {
    // URL parsing/percent decoding and base64url decoding use maintained
    // parsers. Bound encoded input before allocating decoded query data.
    let query = uri
        .query()
        .ok_or_else(|| NetError::from("missing DNS parameter"))?;
    if query.len() > MAX_MESSAGE.div_ceil(3) * 4 + 1024 {
        return Err(NetError::RequestTooLarge);
    }
    let parsed = url::Url::parse(&format!("https://dns.invalid/?{query}"))
        .map_err(|e| NetError::from(e.to_string()))?;
    let mut values = parsed.query_pairs().filter(|(key, _)| key == "dns");
    let (_, value) = values
        .next()
        .ok_or_else(|| NetError::from("missing DNS parameter"))?;
    if values.next().is_some() {
        return Err(NetError::from("duplicate DNS parameter"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(value.as_bytes())
        .map_err(|_| NetError::from("invalid DNS parameter"))?;
    if bytes.len() > MAX_MESSAGE {
        return Err(NetError::RequestTooLarge);
    }
    Ok(bytes)
}

#[derive(Clone)]
struct Responder(Arc<Mutex<Stream>>);
#[async_trait::async_trait]
impl ResponseHandler for Responder {
    async fn send_response<'a>(
        &mut self,
        response: MessageResponse<
            '_,
            'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
        >,
    ) -> Result<ResponseInfo, NetError> {
        let mut bytes = Vec::with_capacity(512);
        let mut encoder = BinEncoder::new(&mut bytes);
        encoder.set_max_size(u16::MAX);
        let info = response.destructive_emit(&mut encoder)?;
        let response = dns_http::response(Version::Http3, bytes.len())?;
        let mut stream = self.0.lock().await;
        stream.send_response(response).await?;
        stream.send_data(Bytes::from(bytes)).await?;
        stream.finish().await?;
        Ok(info)
    }
}
