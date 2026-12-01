//! Bounded renewal on the already verified worker HTTPS client. Called only
//! after an explicit options opt-in; the server requires a separate grant.
use chrono::{DateTime, Duration, Utc};
use reqwest::{header::AUTHORIZATION, Client, StatusCode};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

#[derive(Debug)]
pub(crate) enum RenewalError {
    Transport,
    CredentialUnavailable,
    AuthDenied,
    HttpStatus(u16),
    InvalidResponse,
}

impl std::fmt::Display for RenewalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CredentialUnavailable => f.write_str("private credential unavailable"),
            Self::Transport => f.write_str("transport failed"),
            Self::AuthDenied => f.write_str("renewal authority denied"),
            Self::HttpStatus(status) => write!(f, "server status {status}"),
            Self::InvalidResponse => f.write_str("invalid renewal acknowledgement"),
        }
    }
}

#[derive(Serialize)]
struct Request {
    audience: &'static str,
    command: &'static str,
    household_id: Uuid,
    gateway_id: Uuid,
    kind: &'static str,
}
#[derive(Deserialize)]
struct Ack {
    ok: bool,
    household_id: Uuid,
    gateway_id: Uuid,
    kind: String,
    credential_id: Uuid,
    expires_at: DateTime<Utc>,
    server_time: DateTime<Utc>,
}

pub(crate) async fn renew(
    http: &Client,
    base: &Url,
    bearer: &str,
    household_id: Uuid,
    gateway_id: Uuid,
) -> Result<(), RenewalError> {
    let id = bearer
        .strip_prefix("Bearer ")
        .and_then(|token| token.split_once('.'))
        .and_then(|(id, _)| Uuid::parse_str(id).ok())
        .ok_or(RenewalError::InvalidResponse)?;
    let mut url = base.clone();
    url.set_path("/worker/network/gateway/renew");
    url.set_query(None);
    url.set_fragment(None);
    let mut response = http
        .post(url)
        .header(AUTHORIZATION, bearer)
        .json(&Request {
            audience: "vantyr-gateway-worker",
            command: "renew_worker_credential",
            household_id,
            gateway_id,
            kind: "dns",
        })
        .send()
        .await
        .map_err(|_| RenewalError::Transport)?;
    if matches!(
        response.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        return Err(RenewalError::AuthDenied);
    }
    if !response.status().is_success() {
        return Err(RenewalError::HttpStatus(response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| RenewalError::Transport)?
    {
        if bytes.len().saturating_add(chunk.len()) > 4096 {
            return Err(RenewalError::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    let ack: Ack = serde_json::from_slice(&bytes).map_err(|_| RenewalError::InvalidResponse)?;
    if !ack.ok
        || ack.household_id != household_id
        || ack.gateway_id != gateway_id
        || ack.kind != "dns"
        || ack.credential_id != id
        || ack.expires_at <= ack.server_time
        || ack.expires_at > ack.server_time + Duration::days(30) + Duration::seconds(60)
    {
        return Err(RenewalError::InvalidResponse);
    }
    Ok(())
}
