//! Internet blocking rules — rule-based management (all / group / agent scope).
//!
//! GET  /api/internet-block-rules           → all rules (admin)
//! POST /api/internet-block-rules           ← {name, scopes}  (admin)
//! PUT  /api/internet-block-rules/:id       ← {enabled}  (admin)
//! DEL  /api/internet-block-rules/:id       (admin)
//!
//! GET  /api/agents/:id/internet-blocked    → {blocked, source}
//! PUT  /api/agents/:id/internet-blocked    ← {blocked}  — creates/removes agent-scoped rule

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::http::audit_ip;
use crate::http::RequireAdmin;
use crate::platform::audit;
use crate::policy::internet_block::db;
use crate::state::AppState;

// ── List ──────────────────────────────────────────────────────────────────────

pub async fn internet_block_rules_list(State(s): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let rules = db::internet_block_rules_list_all(&s.db).await?;
    Ok(Json(serde_json::json!({ "rules": rules })))
}

// ── Create ────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct InternetBlockScope {
    pub kind: String,
    pub group_id: Option<Uuid>,
    pub agent_id: Option<Uuid>,
}

#[derive(Deserialize)]
pub struct CreateInternetBlockRule {
    #[serde(default)]
    pub name: String,
    pub scopes: Vec<InternetBlockScope>,
    #[serde(default)]
    pub schedules: Vec<crate::policy::RuleScheduleJson>,
}

pub async fn internet_block_rules_create(
    State(s): State<Arc<AppState>>,
    RequireAdmin(user): RequireAdmin,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<CreateInternetBlockRule>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let ip = audit_ip(&headers, addr);
    let scopes: Vec<(String, Option<Uuid>, Option<Uuid>)> = body
        .scopes
        .iter()
        .map(|s| (s.kind.clone(), s.group_id, s.agent_id))
        .collect();

    let id = db::internet_block_rule_create(&s.db, &body.name, &scopes, &body.schedules).await?;
    audit::insert_audit_log_traced(
        &s.db,
        user.username.as_str(),
        None,
        "internet_block_rule_create",
        "ok",
        &serde_json::json!({ "id": id }),
        ip.as_deref(),
    )
    .await;
    push_to_affected(&s, &scopes).await;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))))
}

// ── Update (toggle enabled) ───────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct UpdateInternetBlockRule {
    pub enabled: bool,
    #[serde(default)]
    pub schedules: Option<Vec<crate::policy::RuleScheduleJson>>,
}

pub async fn internet_block_rules_update(
    Path(rule_id): Path<i64>,
    State(s): State<Arc<AppState>>,
    RequireAdmin(user): RequireAdmin,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<UpdateInternetBlockRule>,
) -> ApiResult<Json<Value>> {
    let ip = audit_ip(&headers, addr);
    if !db::internet_block_rule_set_enabled(&s.db, rule_id, body.enabled).await? {
        return Err(ApiError::not_found("Not found"));
    }
    if let Some(sched) = body.schedules.as_ref() {
        db::internet_block_rule_set_schedules(&s.db, rule_id, sched).await?;
    }
    audit::insert_audit_log_traced(
        &s.db,
        user.username.as_str(),
        None,
        "internet_block_rule_update",
        "ok",
        &serde_json::json!({ "id": rule_id, "enabled": body.enabled }),
        ip.as_deref(),
    )
    .await;
    crate::agent_ws::policy_push::push_internet_block_to_all_connected(&s).await;
    Ok(Json(serde_json::json!({ "ok": true })))
}

// ── Delete ────────────────────────────────────────────────────────────────────

pub async fn internet_block_rules_delete(
    Path(rule_id): Path<i64>,
    State(s): State<Arc<AppState>>,
    RequireAdmin(user): RequireAdmin,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    let ip = audit_ip(&headers, addr);
    if !db::internet_block_rule_delete(&s.db, rule_id).await? {
        return Err(ApiError::not_found("Not found"));
    }
    audit::insert_audit_log_traced(
        &s.db,
        user.username.as_str(),
        None,
        "internet_block_rule_delete",
        "ok",
        &serde_json::json!({ "id": rule_id }),
        ip.as_deref(),
    )
    .await;
    // The scopes are gone with the rule, so push to everyone rather than look them up first.
    crate::agent_ws::policy_push::push_internet_block_to_all_connected(&s).await;
    Ok(Json(serde_json::json!({ "ok": true })))
}

// ── Per-agent GET / PUT (quick toggle) ───────────────────────────────────────

pub async fn agent_internet_blocked_get(
    Path(id): Path<Uuid>,
    State(s): State<Arc<AppState>>,
) -> Json<Value> {
    let blocked = db::get_agent_internet_blocked(&s.db, id)
        .await
        .unwrap_or(false);
    let source = db::get_agent_internet_block_source(&s.db, id)
        .await
        .unwrap_or(None);
    Json(serde_json::json!({ "blocked": blocked, "source": source }))
}

#[derive(Deserialize)]
pub struct AgentInternetBlockedBody {
    blocked: bool,
}

pub async fn agent_internet_blocked_put(
    Path(id): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    RequireAdmin(user): RequireAdmin,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<AgentInternetBlockedBody>,
) -> ApiResult<Json<Value>> {
    let ip = audit_ip(&headers, addr);
    db::set_agent_internet_blocked(&s.db, id, body.blocked).await?;
    audit::insert_audit_log_traced(
        &s.db,
        user.username.as_str(),
        Some(id),
        "set_agent_internet_blocked",
        "ok",
        &serde_json::json!({ "blocked": body.blocked }),
        ip.as_deref(),
    )
    .await;
    crate::agent_ws::policy_push::push_internet_policy_to_agent(&s, id).await;
    Ok(agent_internet_blocked_get(Path(id), State(s)).await)
}

// ── Internal ──────────────────────────────────────────────────────────────────

async fn push_to_affected(s: &Arc<AppState>, scopes: &[(String, Option<Uuid>, Option<Uuid>)]) {
    if scopes.iter().any(|(k, _, _)| k == "all" || k == "group") {
        crate::agent_ws::policy_push::push_internet_block_to_all_connected(s).await;
    } else {
        for (_, _, agent_id) in scopes {
            if let Some(id) = agent_id {
                crate::agent_ws::policy_push::push_internet_policy_to_agent(s, *id).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentControl;
    use crate::test_support::{self, control};
    use tokio::sync::mpsc::Receiver;

    /// What the device ends up holding after the queued commands, as its agent applies them:
    /// the last always-on flag and the last rule list.
    fn drain(rx: &mut Receiver<AgentControl>) -> (Option<bool>, Option<usize>) {
        let (mut blocked, mut rules) = (None, None);
        while let Ok(AgentControl::Text(text)) = rx.try_recv() {
            let v: Value = serde_json::from_str(&text).unwrap();
            match v["type"].as_str() {
                Some("set_network_policy") => blocked = Some(v["blocked"] == true),
                Some("set_internet_block_rules") => {
                    rules = Some(v["rules"].as_array().unwrap().len());
                }
                _ => {}
            }
        }
        (blocked, rules)
    }

    async fn create(s: &Arc<AppState>, scope: InternetBlockScope, scheduled: bool) -> i64 {
        let schedules = if scheduled {
            vec![crate::policy::RuleScheduleJson {
                day_of_week: 1,
                start_minute: 0,
                end_minute: 60,
            }]
        } else {
            vec![]
        };
        let (_, Json(body)) = internet_block_rules_create(
            State(s.clone()),
            RequireAdmin(test_support::admin()),
            HeaderMap::new(),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))),
            Json(CreateInternetBlockRule {
                name: "r".into(),
                scopes: vec![scope],
                schedules,
            }),
        )
        .await
        .unwrap();
        body["id"].as_i64().unwrap()
    }

    async fn delete(s: &Arc<AppState>, id: i64) {
        let _ = internet_block_rules_delete(
            Path(id),
            State(s.clone()),
            RequireAdmin(test_support::admin()),
            HeaderMap::new(),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))),
        )
        .await
        .unwrap();
    }

    // Deleting a rule must leave the device with the right flag and rule list, or a device
    // stays blocked (or keeps a curfew) until it reconnects.
    #[sqlx::test]
    async fn rule_changes_reach_the_connected_device(pool: sqlx::PgPool) -> anyhow::Result<()> {
        let (s, agent, _) = test_support::state(pool.clone()).await?;
        let (_conn, mut rx, _shutdown) = control::connect(&s, agent, 64);
        let group: Uuid =
            sqlx::query_scalar("INSERT INTO agent_groups (name) VALUES ('kids') RETURNING id")
                .fetch_one(&pool)
                .await?;
        sqlx::query("INSERT INTO agent_group_members (group_id, agent_id) VALUES ($1, $2)")
            .bind(group)
            .bind(agent)
            .execute(&pool)
            .await?;

        let curfew = create(
            &s,
            InternetBlockScope {
                kind: "agent".into(),
                group_id: None,
                agent_id: Some(agent),
            },
            true,
        )
        .await;
        assert_eq!(drain(&mut rx), (Some(false), Some(1)));

        let always = create(
            &s,
            InternetBlockScope {
                kind: "group".into(),
                group_id: Some(group),
                agent_id: None,
            },
            false,
        )
        .await;
        assert_eq!(drain(&mut rx), (Some(true), Some(2)));

        delete(&s, always).await;
        assert_eq!(drain(&mut rx), (Some(false), Some(1)));

        delete(&s, curfew).await;
        assert_eq!(drain(&mut rx), (Some(false), Some(0)));
        Ok(())
    }
}
