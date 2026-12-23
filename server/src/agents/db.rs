//! Agent identity, system info snapshots, icons, and connection history.

use std::collections::HashMap;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use ts_rs::TS;
use uuid::Uuid;

use super::signed_in_user::{hide_machine_accounts, is_machine_account};

/// Final credential revalidation after the WebSocket upgrade. Match both UUID
/// and the hash authenticated by the HTTP handler; name alone is insufficient.
/// Record the touch and session in one transaction, only if that credential is
/// still installed. The caller holds the lifecycle write gate through registration.
pub async fn register_authenticated_agent(
    pool: &PgPool,
    agent_id: Uuid,
    authenticated_hash: &str,
) -> Result<Option<i64>> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query!(
        "UPDATE agents SET last_seen = NOW() WHERE id = $1 AND api_token_hash = $2",
        agent_id,
        authenticated_hash,
    )
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(None);
    }
    let session_id = sqlx::query_scalar!(
        "INSERT INTO agent_sessions (agent_id) VALUES ($1) RETURNING id",
        agent_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(session_id))
}

/// Update `last_seen` when the agent disconnects.
pub async fn touch_agent(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query!("UPDATE agents SET last_seen = NOW() WHERE id = $1", id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn agent_name_by_id(pool: &PgPool, id: Uuid) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar!("SELECT name FROM agents WHERE id = $1", id)
            .fetch_optional(pool)
            .await?,
    )
}

/// Stable agent id + optional per-machine API token hash (Argon2). Used by WebSocket auth.
pub async fn get_agent_auth_by_name(
    pool: &PgPool,
    name: &str,
) -> Result<Option<(Uuid, Option<String>)>> {
    let row = sqlx::query!(
        "SELECT id, api_token_hash FROM agents WHERE name = $1",
        name
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| (r.id, r.api_token_hash)))
}

pub async fn delete_agents_by_ids(pool: &PgPool, agent_ids: &[Uuid]) -> Result<u64> {
    if agent_ids.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query!("DELETE FROM agents WHERE id = ANY($1)", agent_ids)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Upsert the latest system/specs snapshot for an agent.
pub async fn upsert_agent_info(
    pool: &PgPool,
    agent_id: Uuid,
    info: &serde_json::Value,
    connection: Uuid,
) -> Result<()> {
    // The monitor list can only be enumerated from an interactive desktop, so
    // snapshots from the Session-0 service arrive without one. Carry a
    // previously-reported list forward when the incoming snapshot omits it, so
    // the dashboard's monitor picker doesn't flicker away between updates. A
    // non-empty incoming list always wins (handles monitors being added/removed).
    let mut info = preserve_monitors(pool, agent_id, info).await;
    let previous = get_agent_info(pool, agent_id).await?;
    let evidence =
        super::network_evidence::observe(&info, previous.as_ref(), connection, chrono::Utc::now());
    info[super::network_evidence::KEY] = evidence;

    sqlx::query!(
        r"
        INSERT INTO agent_info (agent_id, info, updated_at)
        VALUES ($1, $2, NOW())
        ON CONFLICT (agent_id)
        DO UPDATE SET info = EXCLUDED.info, updated_at = NOW()
        ",
        agent_id,
        info,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The agent's self-reported IANA timezone (e.g. `Australia/Perth`), if it sent one.
///
/// Recall buckets activity into *days*, and a day only means something in a local
/// timezone: bucketing a UTC+8 user's activity by UTC days puts their morning in
/// yesterday's summary and splits every real day across two rows. Agents report this
/// in `agent_info`; older agents that don't are handled by the caller's fallback.
pub async fn agent_timezone(pool: &PgPool, agent_id: Uuid) -> Result<Option<String>> {
    let tz: Option<String> = sqlx::query_scalar!(
        "SELECT info->>'timezone' FROM agent_info WHERE agent_id = $1",
        agent_id,
    )
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(tz.filter(|s| !s.trim().is_empty()))
}

/// Returns `info` with a `monitors` array carried over from the stored snapshot
/// when the incoming one has no non-empty list. Returns `info` unchanged when it
/// already carries monitors or there's nothing to preserve.
async fn preserve_monitors(
    pool: &PgPool,
    agent_id: Uuid,
    info: &serde_json::Value,
) -> serde_json::Value {
    let has_monitors = |v: &serde_json::Value| {
        v.get("monitors")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|a| !a.is_empty())
    };
    if has_monitors(info) {
        return info.clone();
    }
    let Ok(Some(prev)) = get_agent_info(pool, agent_id).await else {
        return info.clone();
    };
    if !has_monitors(&prev) {
        return info.clone();
    }
    let mut merged = info.clone();
    if let (Some(obj), Some(monitors)) = (merged.as_object_mut(), prev.get("monitors")) {
        obj.insert("monitors".to_string(), monitors.clone());
    }
    merged
}

/// Fetch the latest stored system/specs snapshot for an agent (if any).
pub async fn get_agent_info(pool: &PgPool, agent_id: Uuid) -> Result<Option<serde_json::Value>> {
    let mut info = sqlx::query_scalar!("SELECT info FROM agent_info WHERE agent_id = $1", agent_id)
        .fetch_optional(pool)
        .await?;
    if let Some(info) = &mut info {
        hide_machine_accounts(info);
    }
    Ok(info)
}

/// The user the agent named in its `agent_info`, if that was reported at or after `since`.
/// Empty when it said that nobody is signed in.
pub async fn signed_in_user_since(
    pool: &PgPool,
    agent_id: Uuid,
    since: DateTime<Utc>,
) -> Result<Option<String>> {
    let user = sqlx::query_scalar!(
        "SELECT info->>'current_user' FROM agent_info WHERE agent_id = $1 AND updated_at >= $2",
        agent_id,
        since,
    )
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(user.map(|user| {
        if is_machine_account(&user) {
            String::new()
        } else {
            user.trim().to_owned()
        }
    }))
}

/// Fetch latest stored agent versions in batch (best-effort; missing entries omitted).
pub async fn agent_versions_batch(
    pool: &PgPool,
    agent_ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, String>> {
    if agent_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows = sqlx::query!(
        r"
        SELECT agent_id, info->>'agent_version' AS agent_version
        FROM agent_info
        WHERE agent_id = ANY($1)
        ",
        agent_ids,
    )
    .fetch_all(pool)
    .await?;

    let mut out = std::collections::HashMap::new();
    for r in rows {
        if let Some(s) = r.agent_version {
            let t = s.trim();
            if !t.is_empty() {
                out.insert(r.agent_id, t.to_string());
            }
        }
    }
    Ok(out)
}

/// Mark an agent session disconnected.
pub async fn end_agent_session(pool: &PgPool, session_id: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE agent_sessions SET disconnected_at = NOW() WHERE id = $1 AND disconnected_at IS NULL",
        session_id,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Every connection ends with the server: called while it shuts down, because the per-device
/// cleanup no longer gets to run.
pub async fn end_all_sessions(pool: &PgPool) -> Result<()> {
    sqlx::query!("UPDATE agent_sessions SET disconnected_at = NOW() WHERE disconnected_at IS NULL")
        .execute(pool)
        .await?;
    Ok(())
}

/// Close sessions left open by a server that stopped without [`end_all_sessions`]. Must run
/// before agents can connect. They end at the last sign of life the device gave before its next
/// connection, so the time it was gone is not counted as connected.
pub async fn end_abandoned_sessions(pool: &PgPool) -> Result<u64> {
    Ok(sqlx::query!(
        r"
        UPDATE agent_sessions s
        SET disconnected_at = GREATEST(
            o.connected_at,
            (SELECT MAX(m.ts) FROM agent_metrics m
             WHERE m.agent_id = o.agent_id AND m.ts BETWEEN o.connected_at AND o.until),
            (SELECT MAX(w.ts) FROM window_events w
             WHERE w.agent_id = o.agent_id AND w.ts BETWEEN o.connected_at AND o.until)
        )
        FROM (
            SELECT a.id, a.agent_id, a.connected_at, COALESCE(
                (SELECT MIN(n.connected_at) FROM agent_sessions n
                 WHERE n.agent_id = a.agent_id AND n.connected_at > a.connected_at),
                NOW()) AS until
            FROM agent_sessions a
            WHERE a.disconnected_at IS NULL
        ) o
        WHERE o.id = s.id
        ",
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// Which of these devices were disconnected for longer than `gap` in one go since the moment
/// paired with them.
pub async fn disconnected_longer_than(
    pool: &PgPool,
    since: &[(Uuid, DateTime<Utc>)],
    gap: chrono::TimeDelta,
) -> Result<Vec<Uuid>> {
    if since.is_empty() {
        return Ok(Vec::new());
    }
    let (ids, moments): (Vec<Uuid>, Vec<DateTime<Utc>>) = since.iter().copied().unzip();
    Ok(sqlx::query_scalar!(
        r#"
        SELECT DISTINCT c.agent_id AS "agent_id!"
        FROM (
            SELECT s.agent_id, s.connected_at, w.moment,
                   LAG(s.disconnected_at) OVER (PARTITION BY s.agent_id ORDER BY s.connected_at)
                       AS previous_end
            FROM UNNEST($1::uuid[], $2::timestamptz[]) AS w(agent_id, moment)
            JOIN agent_sessions s ON s.agent_id = w.agent_id
             AND (s.disconnected_at IS NULL OR s.disconnected_at >= w.moment)
        ) c
        WHERE c.connected_at > c.moment
          AND (c.previous_end IS NULL
               OR c.connected_at - c.previous_end > make_interval(secs => $3))
        "#,
        &ids,
        &moments,
        gap.num_seconds() as f64,
    )
    .fetch_all(pool)
    .await?)
}

/// Session timestamps for many agents in one round-trip.
pub async fn agent_last_session_times_batch(
    pool: &PgPool,
    agent_ids: &[Uuid],
) -> Result<HashMap<Uuid, (Option<DateTime<Utc>>, Option<DateTime<Utc>>)>> {
    if agent_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query!(
        r"
        SELECT agent_id,
               MAX(connected_at)    AS last_connected_at,
               MAX(disconnected_at) AS last_disconnected_at
        FROM agent_sessions
        WHERE agent_id = ANY($1)
        GROUP BY agent_id
        ",
        agent_ids,
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.agent_id,
                (row.last_connected_at, row.last_disconnected_at),
            )
        })
        .collect())
}

/// One enrolled device as listed by the dashboard.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct AgentRow {
    pub id: Uuid,
    pub name: String,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub icon: Option<String>,
}

/// A device with its live connection state: the entries of `GET /api/agents/overview` and of
/// the viewer socket's `init` event.
#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct AgentOverview {
    pub id: Uuid,
    pub name: String,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub icon: Option<String>,
    /// Latest stored agent version (from `agent_info`), if any.
    pub agent_version: Option<String>,
    pub online: bool,
    /// When the current connection started; `null` while offline.
    pub connected_at: Option<DateTime<Utc>>,
    pub last_connected_at: Option<DateTime<Utc>>,
    pub last_disconnected_at: Option<DateTime<Utc>>,
}

impl AgentOverview {
    pub fn new(
        agent: AgentRow,
        agent_version: Option<String>,
        connected_at: Option<DateTime<Utc>>,
        (last_connected_at, last_disconnected_at): (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
    ) -> Self {
        Self {
            id: agent.id,
            name: agent.name,
            first_seen: agent.first_seen,
            last_seen: agent.last_seen,
            icon: agent.icon,
            agent_version,
            online: connected_at.is_some(),
            connected_at,
            last_connected_at,
            last_disconnected_at,
        }
    }
}

pub async fn list_agents(pool: &PgPool) -> Result<Vec<AgentRow>> {
    // Row-read failures propagate instead of fabricating values (e.g. `Utc::now()` for a
    // missing `first_seen`), so schema drift fails loudly rather than returning silently-wrong data.
    Ok(sqlx::query_as!(
        AgentRow,
        "SELECT id, name, first_seen, last_seen, icon FROM agents ORDER BY last_seen DESC",
    )
    .fetch_all(pool)
    .await?)
}

/// Set (or clear) an agent icon label.
pub async fn set_agent_icon(pool: &PgPool, agent_id: Uuid, icon: Option<&str>) -> Result<()> {
    sqlx::query!("UPDATE agents SET icon = $2 WHERE id = $1", agent_id, icon)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_agent_icon(pool: &PgPool, agent_id: Uuid) -> Result<Option<String>> {
    let v: Option<String> = sqlx::query_scalar!("SELECT icon FROM agents WHERE id = $1", agent_id)
        .fetch_optional(pool)
        .await?
        .flatten();
    Ok(v)
}

/// One row of the global connection log (`GET /api/agent-sessions`).
#[derive(Serialize, TS)]
#[ts(export)]
pub struct AgentSessionRow {
    pub id: i64,
    pub agent_id: Uuid,
    pub agent_name: String,
    pub connected_at: DateTime<Utc>,
    pub disconnected_at: Option<DateTime<Utc>>,
}

pub async fn list_recent_sessions(pool: &PgPool, limit: i64) -> Result<Vec<AgentSessionRow>> {
    Ok(sqlx::query_as!(
        AgentSessionRow,
        r"
        SELECT
            s.id, s.agent_id, s.connected_at, s.disconnected_at,
            a.name as agent_name
        FROM agent_sessions s
        JOIN agents a ON a.id = s.agent_id
        ORDER BY s.connected_at DESC
        LIMIT $1
        ",
        limit,
    )
    .fetch_all(pool)
    .await?)
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[sqlx::test]
    async fn sessions_left_open_end_at_the_last_sign_of_life(db: PgPool) {
        let (s, agent, _) = crate::test_support::state(db).await.unwrap();
        let at =
            |text: &str| -> DateTime<Utc> { format!("2026-05-01T{text}:00Z").parse().unwrap() };
        for (from, to) in [
            ("06:00", None),
            ("08:00", Some("09:00")),
            ("10:00", None),
            ("12:00", None),
        ] {
            sqlx::query("INSERT INTO agent_sessions (agent_id, connected_at, disconnected_at) VALUES ($1,$2,$3)")
                .bind(agent).bind(at(from)).bind(to.map(at)).execute(&s.db).await.unwrap();
        }
        for ts in ["07:30", "10:20", "12:45"] {
            sqlx::query("INSERT INTO agent_metrics VALUES ($1,$2,0,0,0,0,0,0,0)")
                .bind(agent)
                .bind(at(ts))
                .execute(&s.db)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO window_events (agent_id, ts) VALUES ($1,$2)")
            .bind(agent)
            .bind(at("10:40"))
            .execute(&s.db)
            .await
            .unwrap();
        assert_eq!(end_abandoned_sessions(&s.db).await.unwrap(), 3);
        let ends = || {
            sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
                "SELECT disconnected_at FROM agent_sessions ORDER BY connected_at",
            )
            .fetch_all(&s.db)
        };
        let closed = ["07:30", "09:00", "10:40", "12:45"].map(|t| Some(at(t)));
        assert_eq!(ends().await.unwrap(), closed);

        sqlx::query("INSERT INTO agent_sessions (agent_id) VALUES ($1)")
            .bind(agent)
            .execute(&s.db)
            .await
            .unwrap();
        end_all_sessions(&s.db).await.unwrap();
        let ends = ends().await.unwrap();
        assert_eq!(ends[..4], closed);
        assert!(ends[4].is_some());
    }
}
