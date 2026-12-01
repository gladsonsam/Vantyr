//! Household-admin requested, bounded diagnostics through the selected gateway.
use super::{authz, db};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgConnection, Row};
use std::sync::Arc;
use uuid::Uuid;
use vantyr_network_dns_settings::{DnsProbeRequest, DnsProbeResult, ProbeRecordType, ProbeTarget};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestBody {
    #[serde(default)]
    pub target: ProbeTarget,
    pub gateway_id: Uuid,
    pub name: String,
    pub record_type: ProbeRecordType,
}
pub async fn create(
    Path(hid): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<RequestBody>,
) -> ApiResult<Json<Value>> {
    let name = body.name.trim().trim_end_matches('.').to_ascii_lowercase();
    vantyr_network_dns_settings::hostname(&name)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let mut tx = state.db.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    if !authz::has_grant_on_conn(&mut tx, user.user_id, hid, authz::NetworkGrant::Admin).await? {
        return Err(ApiError::forbidden());
    }
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_gateways WHERE id=$1 AND household_id=$2 AND kind='dns' AND enabled AND revoked_at IS NULL)").bind(body.gateway_id).bind(hid).fetch_one(&mut *tx).await?;
    if !exists {
        return Err(ApiError::not_found("DNS gateway not found"));
    }
    if super::dns_management_db::desired_on_conn(&mut tx, hid)
        .await?
        .is_none()
    {
        return Err(ApiError::conflict(
            "Save your DNS settings before running a gateway check",
        ));
    }
    let now = Utc::now();
    let recent:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_dns_diagnostics WHERE household_id=$1 AND requested_at>$2)").bind(hid).bind(now-chrono::Duration::seconds(2)).fetch_one(&mut *tx).await?;
    if recent {
        return Err(ApiError::conflict(
            "Wait a moment before running another DNS check",
        ));
    }
    let pending:i64=sqlx::query_scalar("SELECT count(*) FROM network_dns_diagnostics WHERE household_id=$1 AND expires_at>$2 AND result IS NULL").bind(hid).bind(now).fetch_one(&mut *tx).await?;
    if pending >= 4 {
        return Err(ApiError::conflict(
            "Four DNS checks are already waiting for a gateway",
        ));
    }
    sqlx::query("DELETE FROM network_dns_diagnostics WHERE household_id=$1 AND id IN (SELECT id FROM network_dns_diagnostics WHERE household_id=$1 ORDER BY requested_at DESC OFFSET 123)").bind(hid).execute(&mut *tx).await?;
    let id = Uuid::new_v4();
    let expires = now + chrono::Duration::seconds(60);
    let target = serde_json::to_value(body.target).map_err(|e| ApiError::Internal(e.into()))?;
    let kind = serde_json::to_value(body.record_type).map_err(|e| ApiError::Internal(e.into()))?;
    sqlx::query("INSERT INTO network_dns_diagnostics(id,household_id,gateway_id,requested_by,name,record_type,requested_at,expires_at,target) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)").bind(id).bind(hid).bind(body.gateway_id).bind(user.user_id).bind(&name).bind(kind.as_str().unwrap()).bind(now).bind(expires).bind(target.as_str().unwrap()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO network_audit(household_id,actor,action,status,detail) VALUES($1,$2,'dns_diagnostic_requested','ok',$3)").bind(hid).bind(&user.username).bind(json!({"probe_id":id,"gateway_id":body.gateway_id,"target":target,"record_type":kind})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"id":id,"state":"pending","expires_at":expires}),
    ))
}
pub async fn get(
    Path((hid, id)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let row=sqlx::query("SELECT id,name,record_type,target,gateway_id,requested_at,expires_at,result,received_at FROM network_dns_diagnostics WHERE household_id=$1 AND id=$2").bind(hid).bind(id).fetch_optional(&state.db).await?.ok_or_else(||ApiError::not_found("DNS check not found"))?;
    let result: Option<Value> = row.get("result");
    let expires: DateTime<Utc> = row.get("expires_at");
    Ok(Json(
        json!({"id":id,"name":row.get::<String,_>("name"),"record_type":row.get::<String,_>("record_type"),"target":row.get::<String,_>("target"),"gateway_id":row.get::<Uuid,_>("gateway_id"),"expires_at":expires,"state":if result.is_some(){"complete"}else if expires<=Utc::now(){"expired"}else{"pending"},"result":result,"received_at":row.get::<Option<DateTime<Utc>>,_>("received_at")}),
    ))
}
pub async fn pending(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    now: DateTime<Utc>,
) -> ApiResult<Vec<DnsProbeRequest>> {
    let rows=sqlx::query("UPDATE network_dns_diagnostics SET delivered_at=COALESCE(delivered_at,$3) WHERE id IN (SELECT id FROM network_dns_diagnostics WHERE household_id=$1 AND gateway_id=$2 AND expires_at>$3 AND result IS NULL ORDER BY requested_at LIMIT 2) RETURNING id,name,record_type,target,expires_at").bind(hid).bind(gid).bind(now).fetch_all(conn).await?;
    rows.into_iter()
        .map(|row| {
            Ok(DnsProbeRequest {
                target: serde_json::from_value(json!(row.get::<String, _>("target")))
                    .map_err(|e| ApiError::Internal(e.into()))?,
                id: row.get("id"),
                name: row.get("name"),
                record_type: serde_json::from_value(json!(row.get::<String, _>("record_type")))
                    .map_err(|e| ApiError::Internal(e.into()))?,
                expires_at: row.get("expires_at"),
            })
        })
        .collect()
}
pub async fn accept(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    results: &[DnsProbeResult],
    now: DateTime<Utc>,
) -> ApiResult<()> {
    if results.len() > 2 {
        return Err(ApiError::bad_request("Too many diagnostic results"));
    }
    for result in results {
        result
            .validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        let existing=sqlx::query("SELECT result FROM network_dns_diagnostics WHERE id=$1 AND household_id=$2 AND gateway_id=$3 AND delivered_at IS NOT NULL AND expires_at>$4 FOR UPDATE").bind(result.id).bind(hid).bind(gid).bind(now).fetch_optional(&mut *conn).await?.ok_or_else(||ApiError::conflict("DNS check was not delivered to this gateway or has expired"))?;
        let value = serde_json::to_value(result).map_err(|e| ApiError::Internal(e.into()))?;
        if let Some(old) = existing.get::<Option<Value>, _>("result") {
            if old != value {
                return Err(ApiError::conflict(
                    "DNS check result changed after completion",
                ));
            }
            continue;
        }
        sqlx::query("UPDATE network_dns_diagnostics SET result=$2,received_at=$3 WHERE id=$1")
            .bind(result.id)
            .bind(value)
            .bind(now)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}
