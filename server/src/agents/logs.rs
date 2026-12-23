//! Per-agent runtime log viewing (pulled live from the connected agent; not stored server-side).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::Extension;
use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::oneshot;
use uuid::Uuid;
use vantyr_protocol::commands::{ListLogSources, ReadLogTail};
use vantyr_protocol::ServerCommand;

use crate::agents::db;
use crate::error::{ApiError, ApiResult};
use crate::http::AuthUser;
use crate::state::AppState;

use crate::http::audit_ip;
use crate::platform::audit;

const DEFAULT_TAIL_MAX_KB: u32 = 512;
const MAX_TAIL_MAX_KB: u32 = 2048;
const LOG_RPC_TIMEOUT: Duration = Duration::from_secs(6);

/// With nobody signed in, only an agent whose service reads logs itself can answer, and it does
/// so at once. The short wait also covers a person who signed in since the agent last said so.
const NOBODY_SIGNED_IN_TIMEOUT: Duration = Duration::from_millis(1500);

/// The agent said on its current connection that nobody is signed in.
async fn nobody_signed_in(s: &AppState, agent_id: Uuid) -> bool {
    let connected_at = s
        .agents
        .connections
        .lock()
        .get(&agent_id)
        .map(|connection| connection.connected_at);
    let Some(since) = connected_at else {
        return false;
    };
    match db::signed_in_user_since(&s.db, agent_id, since).await {
        Ok(user) => user.is_some_and(|user| user.is_empty()),
        Err(error) => {
            tracing::warn!(%agent_id, %error, "could not read who is signed in");
            false
        }
    }
}

fn no_answer(nobody: bool, timeout_message: &'static str) -> (&'static str, ApiError) {
    if nobody {
        (
            "nobody_signed_in",
            ApiError::coded(
                StatusCode::CONFLICT,
                "nobody_signed_in",
                "Nobody is signed in on this device, and its agent can only read logs while someone is.",
            ),
        )
    } else {
        (
            "timeout",
            ApiError::coded(StatusCode::GATEWAY_TIMEOUT, "timeout", timeout_message),
        )
    }
}

const fn answer_timeout(nobody: bool) -> Duration {
    if nobody {
        NOBODY_SIGNED_IN_TIMEOUT
    } else {
        LOG_RPC_TIMEOUT
    }
}

#[derive(Deserialize, Default)]
pub struct TailQuery {
    kind: Option<String>,
    max_kb: Option<u32>,
}

pub async fn agent_log_sources(
    Path(agent_id): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    if !user.is_operator() {
        return Err(ApiError::Empty(StatusCode::FORBIDDEN));
    }
    let _ = (headers, addr);

    let nobody = nobody_signed_in(&s, agent_id).await;
    let rid = Uuid::new_v4();
    let (tx, rx) = oneshot::channel::<serde_json::Value>();
    s.rpc.register_log_waiter(rid, tx);

    let cmd = ServerCommand::ListLogSources(ListLogSources::new(&rid.to_string()));
    if let Err(e) = s.agents.send_command(agent_id, &cmd) {
        s.rpc.remove_log_waiter(rid);
        return Err(ApiError::custom(e.response()));
    }

    match tokio::time::timeout(answer_timeout(nobody), rx).await {
        Ok(Ok(val)) => Ok(Json(val)),
        Ok(Err(_)) => Err(ApiError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal wait channel closed.",
        )),
        Err(_) => {
            s.rpc.remove_log_waiter(rid);
            Err(no_answer(nobody, "Timed out waiting for agent log sources.").1)
        }
    }
}

pub async fn agent_log_tail(
    Path(agent_id): Path<Uuid>,
    Query(q): Query<TailQuery>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    if !user.is_operator() {
        return Err(ApiError::Empty(StatusCode::FORBIDDEN));
    }
    let ip = audit_ip(&headers, addr);

    let kind = q.kind.unwrap_or_else(|| "local_agent".into());
    let kind = kind.trim().to_string();
    if kind.is_empty() || kind.len() > 64 {
        return Err(ApiError::coded(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "kind must be a non-empty string",
        ));
    }
    let max_kb = q.max_kb.unwrap_or(DEFAULT_TAIL_MAX_KB).min(MAX_TAIL_MAX_KB);

    let nobody = nobody_signed_in(&s, agent_id).await;
    let rid = Uuid::new_v4();
    let (tx, rx) = oneshot::channel::<serde_json::Value>();
    s.rpc.register_log_waiter(rid, tx);

    let cmd =
        ServerCommand::ReadLogTail(ReadLogTail::new(&rid.to_string(), &kind, u64::from(max_kb)));
    if let Err(e) = s.agents.send_command(agent_id, &cmd) {
        s.rpc.remove_log_waiter(rid);
        audit::insert_audit_log_traced(
            &s.db,
            user.username.as_str(),
            Some(agent_id),
            "view_agent_logs",
            "error",
            &serde_json::json!({ "error": "agent_offline" }),
            ip.as_deref(),
        )
        .await;
        return Err(ApiError::custom(e.response()));
    }

    let out = match tokio::time::timeout(answer_timeout(nobody), rx).await {
        Ok(Ok(val)) => {
            audit::insert_audit_log_dedup_traced(
                &s.db,
                audit::AuditLogDedup {
                    actor: user.username.as_str(),
                    agent_id: Some(agent_id),
                    action: "view_agent_logs",
                    status: "ok",
                    detail: &serde_json::json!({ "kind": kind, "max_kb": max_kb }),
                    dedup_window_secs: 2,
                    client_ip: ip.as_deref(),
                },
            )
            .await;
            Ok(Json(val))
        }
        Ok(Err(_)) => Err(ApiError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal wait channel closed.",
        )),
        Err(_) => {
            s.rpc.remove_log_waiter(rid);
            let (code, error) = no_answer(nobody, "Timed out waiting for agent log tail.");
            audit::insert_audit_log_traced(
                &s.db,
                user.username.as_str(),
                Some(agent_id),
                "view_agent_logs",
                "error",
                &serde_json::json!({ "error": code }),
                ip.as_deref(),
            )
            .await;
            Err(error)
        }
    };

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentControl;
    use axum::response::IntoResponse;
    use serde_json::json;

    async fn sources(s: Arc<AppState>, agent: Uuid) -> (StatusCode, Value) {
        let response = agent_log_sources(
            Path(agent),
            State(s),
            Extension(crate::test_support::admin()),
            HeaderMap::new(),
            ConnectInfo("127.0.0.1:1234".parse().unwrap()),
        )
        .await
        .into_response();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[sqlx::test]
    async fn logs_say_nobody_is_signed_in_only_when_the_agent_said_so(db: sqlx::PgPool) {
        let (s, agent, _) = crate::test_support::state(db).await.unwrap();
        let (_, mut queue, _) = crate::test_support::control::connect(&s, agent, 8);
        let info = |user: &'static str, age: &'static str| {
            sqlx::query("INSERT INTO agent_info VALUES ($1,$2,NOW()+$3::interval) ON CONFLICT (agent_id) DO UPDATE SET info=EXCLUDED.info, updated_at=EXCLUDED.updated_at")
                .bind(agent).bind(json!({"current_user": user})).bind(age).execute(&s.db)
        };
        assert!(!nobody_signed_in(&s, agent).await, "nothing reported");
        info("PC$", "-1 hour").await.unwrap();
        assert!(!nobody_signed_in(&s, agent).await, "earlier connection");
        info("alice", "1 second").await.unwrap();
        assert!(!nobody_signed_in(&s, agent).await);
        info("PC$", "1 second").await.unwrap();
        assert!(nobody_signed_in(&s, agent).await);

        let (status, body) = sources(s.clone(), agent).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "nobody_signed_in");

        // An agent whose service reads logs answers in the same state.
        while queue.try_recv().is_ok() {}
        let reply = async {
            let Some(AgentControl::Text(command)) = queue.recv().await else {
                panic!("expected a command")
            };
            let command: Value = serde_json::from_str(&command).unwrap();
            let id = command["request_id"].as_str().unwrap().parse().unwrap();
            let _ = s
                .rpc
                .try_complete_log_waiter(id, json!({"sources": ["service"]}));
        };
        let ((status, body), ()) = tokio::join!(sources(s.clone(), agent), reply);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sources"], json!(["service"]));
    }
}
