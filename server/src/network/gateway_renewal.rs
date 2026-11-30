//! Explicitly delegated service renewal. No token or scope changes, no expired
//! credential revival, and no ambient upgrade of existing credentials.
use std::{net::SocketAddr, sync::Arc};

use axum::{
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, StatusCode},
    Json,
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{gateway_auth, gateway_db, gateway_service};
use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenewalBody {
    audience: String,
    command: String,
    household_id: Uuid,
    gateway_id: Uuid,
    kind: String,
}

#[derive(Serialize)]
pub struct RenewalAck {
    ok: bool,
    household_id: Uuid,
    gateway_id: Uuid,
    kind: String,
    credential_id: Uuid,
    expires_at: DateTime<Utc>,
    server_time: DateTime<Utc>,
    renewed: bool,
}

fn denied() -> ApiError {
    ApiError::status(
        StatusCode::UNAUTHORIZED,
        "invalid renewable service credential",
    )
}

pub async fn renew(
    State(state): State<Arc<AppState>>,
    _peer: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<RenewalBody>,
) -> ApiResult<Json<RenewalAck>> {
    if body.audience != gateway_auth::AUDIENCE
        || body.command != gateway_auth::COMMAND_RENEW_CREDENTIAL
        || !gateway_auth::GATEWAY_KINDS.contains(&body.kind.as_str())
    {
        return Err(denied());
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let (id, _) = gateway_auth::parse_bearer(bearer).ok_or_else(denied)?;
    let mut tx = state.db.begin().await?;
    if !gateway_db::lock_household_and_gateway(&mut tx, body.household_id, body.gateway_id).await? {
        return Err(denied());
    }
    // Lock the credential before sampling authority time: a lock wait must
    // never turn an already expired credential into a renewable one.
    let Some(credential) = gateway_db::auth_credential_scoped(
        &mut tx,
        id,
        body.household_id,
        body.gateway_id,
        &body.kind,
    )
    .await?
    else {
        return Err(denied());
    };
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    gateway_service::authorize_worker_on_conn(
        &mut tx,
        bearer,
        body.household_id,
        body.gateway_id,
        &body.kind,
        gateway_auth::COMMAND_RENEW_CREDENTIAL,
        now,
    )
    .await?;
    let renewed = credential.expires_at < now + Duration::days(7);
    let expires_at = if renewed {
        sqlx::query_scalar::<_,DateTime<Utc>>(
            "UPDATE network_gateway_credentials SET expires_at=clock_timestamp()+INTERVAL '30 days' WHERE id=$1 AND household_id=$2 AND gateway_id=$3 AND revoked_at IS NULL AND expires_at>clock_timestamp() RETURNING expires_at"
        ).bind(id).bind(body.household_id).bind(body.gateway_id).fetch_optional(&mut *tx).await?.ok_or_else(denied)?
    } else {
        credential.expires_at
    };
    tx.commit().await?;
    Ok(Json(RenewalAck {
        ok: true,
        household_id: body.household_id,
        gateway_id: body.gateway_id,
        kind: body.kind,
        credential_id: id,
        expires_at,
        server_time: now,
        renewed,
    }))
}
