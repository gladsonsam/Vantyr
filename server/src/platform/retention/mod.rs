//! Retention: telemetry retention settings, and the background prune that applies them
//! together with the optional fixed-age limits for other features' tables.

use std::sync::Arc;

use anyhow::Result;
use axum::{routing::get, Router};
use sqlx::PgPool;

use crate::agents::telemetry::db as telemetry_db;
use crate::policy::alert_rules::db as alert_db;
use crate::scripts::scheduled::db as scheduled_db;
use crate::scripts::software_inventory::db as software_db;
use crate::state::AppState;

mod api;
pub mod db;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/agents/{id}/retention",
            get(api::agent_retention_get)
                .put(api::agent_retention_put)
                .delete(api::agent_retention_delete),
        )
        .route(
            "/settings/retention",
            get(api::retention_global_get).put(api::retention_global_put),
        )
}

const ENV_AUDIT_DAYS: &str = "VANTYR_AUDIT_DAYS";
const MIN_AUDIT_DAYS: i64 = 30;
/// 100 years; keeps the value well inside a Postgres interval.
const MAX_AUDIT_DAYS: i64 = 36_500;

/// Days of audit history to keep. `None` keeps everything: that is the default, and
/// also what a value that cannot be understood means, because deletion is final.
fn audit_days(raw: Option<&str>) -> Option<i64> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    match raw.parse::<i64>() {
        Ok(days) if days >= MIN_AUDIT_DAYS => Some(days.min(MAX_AUDIT_DAYS)),
        Ok(days) if days > 0 => {
            tracing::warn!(
                days,
                "{ENV_AUDIT_DAYS} is below {MIN_AUDIT_DAYS}; keeping {MIN_AUDIT_DAYS} days of audit history"
            );
            Some(MIN_AUDIT_DAYS)
        }
        Ok(0) => None,
        _ => {
            tracing::warn!("{ENV_AUDIT_DAYS} is not a number of days; keeping all audit history");
            None
        }
    }
}

/// Optional extra pruning (alert history + old software rows + script executions,
/// gateway reports and BYOD enrollment history). Telemetry uses
/// [`db::prune_telemetry_by_retention`]. Called once at startup and on every
/// tick of [`spawn_prune_task`].
pub async fn prune_auxiliary_retention(
    pool: &PgPool,
    alert_event_days: Option<i64>,
    software_inventory_days: Option<i64>,
    script_execution_days: Option<i64>,
    metrics_days: Option<i64>,
) -> Result<()> {
    if let Some(d) = alert_event_days {
        let n = alert_db::events::prune_alert_events_by_age(pool, d).await?;
        if n > 0 {
            tracing::info!(rows = n, "pruned old alert_rule_events by retention");
        }
    }
    if let Some(d) = software_inventory_days {
        let n = software_db::prune_agent_software_by_age(pool, d).await?;
        if n > 0 {
            tracing::info!(rows = n, "pruned old agent_software rows by retention");
        }
    }
    if let Some(d) = script_execution_days {
        let n = scheduled_db::executions::prune_script_executions_by_age(pool, d).await?;
        if n > 0 {
            tracing::info!(
                rows = n,
                "pruned old scheduled_script_executions by retention"
            );
        }
    }
    if let Some(d) = metrics_days {
        let n = telemetry_db::metrics::prune_metrics_by_age(pool, d).await?;
        if n > 0 {
            tracing::info!(rows = n, "pruned old agent_metrics by retention");
        }
    }
    if let Some(days) = audit_days(std::env::var(ENV_AUDIT_DAYS).ok().as_deref()) {
        match db::prune_audit(pool, days).await {
            Ok(rows) if rows > 0 => tracing::info!(rows, "pruned old audit rows by retention"),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "audit history prune failed"),
        }
    }
    // Gateway reports are privacy-minimal observations: bound by age and count
    // even for gateways that stop sending heartbeats.
    let n = crate::network::prune_gateway_reports(pool).await?;
    if n > 0 {
        tracing::info!(
            rows = n,
            "pruned old Vantyr Network gateway reports by retention"
        );
    }
    // Durable DNS observations are age+count bounded on every ingest, but idle
    // households need this production sweep. It prunes both event rows and
    // replay receipts; failures are logged without suppressing other work.
    match crate::network::prune_dns_events(pool).await {
        Ok(rows) => {
            if rows > 0 {
                tracing::info!(rows, "pruned old Vantyr Network DNS events by retention");
            }
        }
        Err(e) => tracing::warn!(error = %e, "Vantyr Network DNS event prune failed"),
    }
    match crate::network::prune_proxy_events(pool).await {
        Ok(rows) if rows > 0 => tracing::info!(rows, "pruned old network proxy observations"),
        Ok(_) => {}
        Err(error) => tracing::warn!(error = %error, "network proxy observation prune failed"),
    }
    // BYOD enrollment history is also age+count bounded. Self-service writes
    // prune their own household, but idle households need this sweep. Each
    // sweep is independent: a failure is logged with its real cause and does
    // not suppress the other retention work or the remaining sweeps.
    match crate::network::prune_enrollment_attempts(pool).await {
        Ok(rows) => {
            if rows > 0 {
                tracing::info!(rows, "pruned old Vantyr Network enrollment attempts");
            }
        }
        Err(e) => tracing::warn!(error = %e, "Vantyr Network enrollment attempt prune failed"),
    }
    match crate::network::prune_enrollment_records(pool).await {
        Ok(rows) => {
            if rows > 0 {
                tracing::info!(
                    rows,
                    "pruned old Vantyr Network grants and verified sessions"
                );
            }
        }
        Err(e) => tracing::warn!(error = %e, "Vantyr Network enrollment record prune failed"),
    }
    Ok(())
}

/// Prune once at startup, then every `ret_secs`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_prune_task(
    state_retention: Arc<AppState>,
    ret_secs: u64,
    alert_days: Option<i64>,
    software_days: Option<i64>,
    script_exec_days: Option<i64>,
    metrics_days: Option<i64>,
    screen_history_days: Option<i64>,
) {
    tokio::spawn(async move {
        let pool_retention = state_retention.db.clone();
        if let Err(e) = db::prune_telemetry_by_retention(&pool_retention).await {
            tracing::warn!(error = %e, "initial retention prune failed");
        }
        if let Err(e) = prune_auxiliary_retention(
            &pool_retention,
            alert_days,
            software_days,
            script_exec_days,
            metrics_days,
        )
        .await
        {
            tracing::warn!(error = %e, "initial auxiliary retention prune failed");
        }
        if let Some(d) = screen_history_days {
            if let Err(e) = crate::recall::retention::prune(state_retention.clone(), d).await {
                tracing::warn!(error = %e, "initial screen-history prune failed");
            }
        }
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(ret_secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(e) = db::prune_telemetry_by_retention(&pool_retention).await {
                tracing::warn!(error = %e, "retention prune failed");
            }
            if let Err(e) = prune_auxiliary_retention(
                &pool_retention,
                alert_days,
                software_days,
                script_exec_days,
                metrics_days,
            )
            .await
            {
                tracing::warn!(error = %e, "auxiliary retention prune failed");
            }
            if let Some(d) = screen_history_days {
                if let Err(e) = crate::recall::retention::prune(state_retention.clone(), d).await {
                    tracing::warn!(error = %e, "screen-history prune failed");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_history_is_kept_unless_a_clear_number_of_days_is_set() {
        for kept in [None, Some(""), Some("0"), Some("-5"), Some("six months")] {
            assert_eq!(audit_days(kept), None, "{kept:?}");
        }
        assert_eq!(audit_days(Some("180")), Some(180));
        assert_eq!(audit_days(Some(" 7 ")), Some(30));
    }

    #[sqlx::test]
    async fn audit_prune_removes_only_old_rows_from_both_logs(pool: PgPool) {
        let home: uuid::Uuid =
            sqlx::query_scalar("INSERT INTO network_households(name) VALUES('Home') RETURNING id")
                .fetch_one(&pool)
                .await
                .unwrap();
        for age in [1, 179, 181, 400] {
            sqlx::query("INSERT INTO audit_log(ts,actor,action,status,detail) VALUES(NOW()-make_interval(days=>$1),'a','x','ok','{}')")
                .bind(age).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO network_audit(ts,household_id,actor,action) VALUES(NOW()-make_interval(days=>$1),$2,'a','x')")
                .bind(age).bind(home).execute(&pool).await.unwrap();
        }
        assert_eq!(db::prune_audit(&pool, 180).await.unwrap(), 4);
        let left: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM audit_log),(SELECT count(*) FROM network_audit)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(left, (2, 2));
    }
}
