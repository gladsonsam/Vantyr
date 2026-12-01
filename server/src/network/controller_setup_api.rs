//! Session/CSRF-protected router setup. Mutation bodies carry an explicit
//! approval after a stored preview; no worker credential can call these routes.
use super::{
    api,
    controller_setup::{self, Action, ChangeRequest, PreviewRequest},
};
use crate::{
    error::ApiResult,
    http::{audit_ip, AuthUser},
    state::AppState,
};
use axum::{
    extract::{ConnectInfo, Extension, Path, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::Arc};
use uuid::Uuid;

async fn preview(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<PreviewRequest>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        controller_setup::preview_for(&state, hid, user.user_id, cid, body).await?,
    ))
}
async fn history(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        controller_setup::history(&state, hid, user.user_id, cid).await?,
    ))
}
async fn read_plan(
    Path((hid, cid, pid)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        controller_setup::read_plan(&state, hid, user.user_id, cid, pid).await?,
    ))
}

async fn change(
    state: Arc<AppState>,
    user: AuthUser,
    target: (Uuid, Uuid),
    action: Action,
    body: ChangeRequest,
    headers: HeaderMap,
    addr: SocketAddr,
) -> ApiResult<Json<Value>> {
    let (hid, cid) = target;
    let plan = body.plan_id;
    let result = if user.dashboard_session_id.is_some() {
        let proof = super::parent_session::ParentSession::from_request(
            &user,
            &headers,
            !matches!(action, Action::Verify),
        )?;
        controller_setup::execute_parent(&state, hid, &proof, cid, action, body).await?
    } else {
        // Preserve existing scoped DNS API callers. Portal plans separately
        // require an exact current parent session in the service.
        controller_setup::execute(&state, hid, user.user_id, cid, action, body).await?
    };
    let name = match action {
        Action::Apply => "network_controller_apply",
        Action::Verify => "network_controller_verify",
        Action::Rollback => "network_controller_rollback",
    };
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        name,
        json!({"connection_id":cid,"plan_id":plan,"state":result["operation"]["state"]}),
    )
    .await;
    Ok(Json(result))
}

macro_rules! handler {
    ($name:ident,$action:expr) => {
        async fn $name(
            Path((hid, cid)): Path<(Uuid, Uuid)>,
            State(state): State<Arc<AppState>>,
            Extension(user): Extension<AuthUser>,
            headers: HeaderMap,
            ConnectInfo(addr): ConnectInfo<SocketAddr>,
            Json(body): Json<ChangeRequest>,
        ) -> ApiResult<Json<Value>> {
            change(state, user, (hid, cid), $action, body, headers, addr).await
        }
    };
}
handler!(apply, Action::Apply);
handler!(verify, Action::Verify);
handler!(rollback, Action::Rollback);

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/controllers/{cid}/plans",
            get(history).post(preview),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/plans/{pid}",
            get(read_plan),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/apply",
            post(apply),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/verify",
            post(verify),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/rollback",
            post(rollback),
        )
        .layer(axum::extract::DefaultBodyLimit::max(4096))
}
