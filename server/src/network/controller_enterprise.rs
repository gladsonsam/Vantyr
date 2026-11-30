//! Parent-only personal Wi-Fi capability discovery. No RADIUS secret, profile
//! mutation, network grant or device/person enrollment is performed by a read.
use super::{controller_portal, controller_service as controllers, parent_session::ParentSession};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

async fn options(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    let (saved, row) = controller_portal::selection(&s, &proof, hid, cid).await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let read = tokio::time::timeout(Duration::from_secs(20), async {
        let version = client
            .application_version_for_site(&saved.site_id)
            .await
            .map_err(controllers::controller_error)?;
        let inventory = client
            .enterprise_inventory(&saved.site_id)
            .await
            .map_err(controllers::controller_error)?;
        let candidates = inventory
            .candidates(&saved.network.network_id)
            .map_err(controllers::controller_error)?;
        // A saved home selection does not authorize another SSID on this LAN.
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|c| saved.network.wifi_ssids.contains(&c.label))
            .collect();
        Ok::<_, ApiError>((version, candidates, inventory.radius_profiles()))
    })
    .await;
    let _ = client.logout().await;
    let (version, candidates, profiles) = read.map_err(|_| {
        ApiError::conflict("Personal Wi-Fi discovery timed out; retry when the router is reachable")
    })??;
    let (current, current_row) = controller_portal::selection(&s, &proof, hid, cid).await?;
    if current.revision != saved.revision || current_row.revision != row.revision {
        return Err(ApiError::conflict(
            "Router or Home Wi-Fi changed; refresh setup",
        ));
    }
    Ok(Json(
        json!({"connection_revision":row.revision,"scope_revision":saved.revision,
        "network_label":saved.network.label,"application_version":version,"wifi":candidates,"radius_profiles":profiles,
        "personal_signin":s.personal_wifi.as_ref().and_then(|service|service.read().ok()).filter(|config|config.home()==hid).map(|config|config.view())}),
    ))
}
pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route(
        "/network/households/{hid}/controllers/{cid}/enterprise/options",
        get(options),
    )
}
