//! Read-only validation of receipts from the retired Wi-Fi creation experiment.
//! Existing router resources and encrypted receipts are never discarded.
use super::{
    controller_custody::WifiKeyScope, controller_db as storage, controller_service as controllers,
};
use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};
use secrecy::SecretString;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;
use vantyr_network_unifi::{
    session::SessionClient, session_provision::NetworkSelection,
    session_provision_execute::CreationPlan,
};

// No Debug/Serialize: this internal row contains encrypted key material.
#[derive(FromRow)]
struct Creation {
    credential_key_id: Uuid,
    wifi_key_ciphertext: Vec<u8>,
    owns_network: bool,
    stage: String,
    network_id: Option<String>,
    network_fingerprint: Option<String>,
    wifi_id: Option<String>,
    wifi_fingerprint: Option<String>,
}
async fn load(conn: &mut PgConnection, hid: Uuid, cid: Uuid, pid: Uuid) -> ApiResult<Creation> {
    sqlx::query_as("SELECT credential_key_id,wifi_key_ciphertext,owns_network,stage,network_id,network_fingerprint,wifi_id,wifi_fingerprint FROM network_controller_creations WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 FOR UPDATE")
        .bind(hid).bind(cid).bind(pid).fetch_optional(conn).await?
        .ok_or_else(||ApiError::not_found("Network preparation not found"))
}
fn scope(hid: Uuid, cid: Uuid, pid: Uuid) -> WifiKeyScope {
    WifiKeyScope {
        household_id: hid,
        connection_id: cid,
        plan_id: pid,
    }
}
fn unavailable() -> ApiError {
    ApiError::conflict("Network preparation needs a fresh review")
}

pub(super) async fn prepared_ownership(
    s: &AppState,
    hid: Uuid,
    cid: Uuid,
    pid: Uuid,
    client: &SessionClient,
) -> ApiResult<vantyr_network_unifi::session_provision_execute::PreparedWifi> {
    let (row, plan) = {
        let mut conn = s.db.acquire().await?;
        let row = load(&mut conn, hid, cid, pid).await?;
        if row.stage != "prepared" {
            return Err(unavailable());
        }
        let saved = storage::find_plan(&mut conn, hid, cid, pid)
            .await?
            .ok_or_else(unavailable)?;
        let plan: CreationPlan = serde_json::from_value(saved.body).map_err(|_| unavailable())?;
        if plan.fingerprint != saved.fingerprint
            || row.owns_network != matches!(plan.draft.network, NetworkSelection::New { .. })
        {
            return Err(unavailable());
        }
        (row, plan)
    };
    let store = controllers::custody(&s.controller_credentials)?;
    if store.key_id() != row.credential_key_id {
        return Err(unavailable());
    }
    let secret = store
        .unseal_wifi_key(scope(hid, cid, pid), &row.wifi_key_ciphertext)
        .map_err(|_| unavailable())?;
    let key = SecretString::from(
        std::str::from_utf8(secret.expose())
            .map_err(|_| unavailable())?
            .to_owned(),
    );
    let network = row.network_id.as_deref().ok_or_else(unavailable)?;
    let wifi = row.wifi_id.as_deref().ok_or_else(unavailable)?;
    let result = client
        .prepared_wifi_ownership(
            &plan,
            network,
            wifi,
            &key,
            row.network_fingerprint.as_deref(),
            row.wifi_fingerprint.as_deref().ok_or_else(unavailable)?,
        )
        .await;
    result.map_err(|error| match error {
        vantyr_network_unifi::Error::StalePlan => {
            ApiError::conflict("Wi-Fi settings changed; review them again")
        }
        error => controllers::controller_error(error),
    })
}

pub(super) async fn ensure_selected(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
    pid: Uuid,
    network: &str,
) -> ApiResult<()> {
    let row = load(conn, hid, cid, pid).await?;
    if row.stage != "prepared"
        || row.network_id.as_deref() != Some(network)
        || row.wifi_id.is_none()
        || row.wifi_fingerprint.is_none()
    {
        return Err(unavailable());
    }
    Ok(())
}

// ZXing Wi-Fi payload grammar: github.com/zxing/zxing/wiki/Barcode-Contents.

pub(super) async fn unrecovered(conn: &mut PgConnection, hid: Uuid, cid: Uuid) -> ApiResult<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_controller_creations WHERE household_id=$1 AND connection_id=$2 AND stage NOT IN ('preview','recovered'))")
        .bind(hid).bind(cid).fetch_one(conn).await?)
}
