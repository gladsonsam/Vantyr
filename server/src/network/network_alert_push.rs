//! One owned, bounded network-notification dispatcher. All DB transactions
//! commit before provider I/O. Only opaque IDs cross that revocation boundary;
//! the browser must authorize a fresh detail read before showing a message.
use super::{network_alert_application as app, network_alert_db as db};
use crate::{
    notify::network_push::{Hint, Outcome, Sender},
    platform::push::db::WebPushSubscription,
};
use chrono::{DateTime, Duration, Utc};
use sqlx::{PgConnection, PgPool};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use uuid::Uuid;

const TARGET_LIMIT: usize = 64;

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    recipient_user_id: Uuid,
    matched_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    targets_sealed: bool,
}
#[derive(sqlx::FromRow)]
struct Material {
    id: i64,
    material_revision: i64,
    endpoint: String,
    p256dh: String,
    auth: String,
}
impl Material {
    fn digest(&self) -> String {
        crate::auth::secrets::sha256_hex_bytes(
            format!("{}\0{}\0{}", self.endpoint, self.p256dh, self.auth).as_bytes(),
        )
    }
    fn subscription(self) -> WebPushSubscription {
        WebPushSubscription {
            id: self.id,
            endpoint: self.endpoint,
            p256dh: self.p256dh,
            auth: self.auth,
        }
    }
}
pub(super) struct Claim {
    pub home: Uuid,
    pub job: Uuid,
    pub target: Uuid,
    lease: Uuid,
    attempts: i32,
}
async fn clock(conn: &mut PgConnection) -> sqlx::Result<DateTime<Utc>> {
    sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(conn)
        .await
}

/// Current rule/recipient/source authorization. History is the immutable match,
/// never authority to keep notifying after a current grant or consent changes.
async fn live_job(
    conn: &mut PgConnection,
    home: Uuid,
    id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<Job>> {
    sqlx::query_as("SELECT o.id,b.recipient_user_id,h.matched_at,LEAST(o.expires_at,h.expires_at) AS expires_at,o.targets_sealed FROM network_alert_outbox o JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id JOIN network_alert_bindings b ON b.household_id=o.household_id AND b.id=o.binding_id JOIN dashboard_users u ON u.id=b.recipient_user_id JOIN network_alert_rules r ON r.household_id=h.household_id AND r.id=h.rule_id JOIN network_gateways g ON g.household_id=h.household_id AND g.id=h.gateway_id WHERE o.household_id=$1 AND o.id=$2 AND o.state NOT IN ('cancelled','expired','terminal') AND o.expires_at>$3 AND h.expires_at>$3 AND b.enabled AND b.recipient_opted_in_at<=h.matched_at AND b.kind='user_push' AND b.provider_id='web_push' AND b.approved_by IS NULL AND g.enabled AND g.revoked_at IS NULL AND (h.device_id IS NULL OR EXISTS(SELECT 1 FROM network_devices d WHERE d.household_id=h.household_id AND d.id=h.device_id)) AND r.body->>'enabled'='true' AND r.body->'recipient_binding_ids' @> jsonb_build_array(b.id::text) AND EXISTS(SELECT 1 FROM network_grants a WHERE a.household_id=$1 AND a.user_id=b.recipient_user_id AND a.grant_name IN ('network_admin','network_events'))")
        .bind(home).bind(id).bind(now).fetch_optional(conn).await
}

/// Round-robin homes using the owned loop's cursor. No new global lock or
/// per-query manager. Multiple processes still serialize claims with H locks.
async fn next_home(pool: &PgPool, after: Uuid) -> sqlx::Result<Option<Uuid>> {
    let query="SELECT o.household_id FROM network_alert_outbox o JOIN network_alert_bindings b ON b.household_id=o.household_id AND b.id=o.binding_id WHERE o.state IN ('pending','retry','sending') AND o.available_at<=clock_timestamp() AND b.kind='user_push' AND o.household_id>$1 GROUP BY o.household_id ORDER BY o.household_id LIMIT 1";
    let next = sqlx::query_scalar(query)
        .bind(after)
        .fetch_optional(pool)
        .await?;
    if next.is_some() || after.is_nil() {
        return Ok(next);
    }
    sqlx::query_scalar(query)
        .bind(Uuid::nil())
        .fetch_optional(pool)
        .await
}

pub(super) async fn claim(pool: &PgPool, home: Uuid) -> anyhow::Result<Option<Claim>> {
    let mut tx = pool.begin().await?;
    app::lock_household_users(&mut tx, home, &[])
        .await
        .map_err(|_| anyhow::anyhow!("notification authority unavailable"))?;
    let now = clock(&mut tx).await?;
    db::cancel_ineligible_jobs(&mut tx, home, now).await?;
    let candidate: Option<Uuid> = sqlx::query_scalar("SELECT id FROM network_alert_outbox WHERE household_id=$1 AND expires_at>$2 AND available_at<=$2 AND (state IN ('pending','retry') OR (state='sending' AND lease_until<=$2)) ORDER BY available_at,id LIMIT 1 FOR UPDATE")
        .bind(home).bind(now).fetch_optional(&mut *tx).await?;
    let Some(id) = candidate else {
        tx.commit().await?;
        return Ok(None);
    };
    let Some(job) = live_job(&mut tx, home, id, now).await? else {
        sqlx::query("UPDATE network_alert_outbox SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' WHERE household_id=$1 AND id=$2")
            .bind(home).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(None);
    };
    if !job.targets_sealed {
        // A subscription/rekey/opt-in after this match cannot receive history.
        // Seal once; a reconnect or retry cannot add targets to an old job.
        let rows:Vec<Material>=sqlx::query_as("SELECT id,material_revision,endpoint,p256dh,auth FROM web_push_subscriptions WHERE user_id=$1 AND network_notifications_opt_in AND material_changed_at<=$2 ORDER BY id LIMIT 65")
            .bind(job.recipient_user_id).bind(job.matched_at).fetch_all(&mut *tx).await?;
        if rows.is_empty() || rows.len() > TARGET_LIMIT {
            sqlx::query("UPDATE network_alert_outbox SET state='terminal',targets_sealed=true,lease_id=NULL,lease_until=NULL,last_error_code='terminal' WHERE household_id=$1 AND id=$2")
                .bind(home).bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(None);
        }
        for row in rows {
            sqlx::query("INSERT INTO network_alert_push_targets(household_id,job_id,id,subscription_id,material_revision,material_sha256,state,available_at,expires_at) VALUES($1,$2,$3,$4,$5,$6,'pending',$7,$8)")
                .bind(home).bind(id).bind(Uuid::new_v4()).bind(row.id).bind(row.material_revision).bind(row.digest()).bind(now).bind(job.expires_at).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE network_alert_outbox SET state='pending',targets_sealed=true,lease_id=NULL,lease_until=NULL WHERE household_id=$1 AND id=$2")
            .bind(home).bind(id).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE network_alert_push_targets SET state=CASE WHEN expires_at<=$3 THEN 'expired' ELSE 'terminal' END,lease_id=NULL,lease_until=NULL WHERE household_id=$1 AND job_id=$2 AND state IN ('pending','retry','sending') AND (expires_at<=$3 OR (attempts>=8 AND (state<>'sending' OR lease_until<=$3)))")
        .bind(home).bind(id).bind(now).execute(&mut *tx).await?;
    let target:Option<(Uuid,i32)>=sqlx::query_as("SELECT id,attempts FROM network_alert_push_targets WHERE household_id=$1 AND job_id=$2 AND expires_at>$3 AND attempts<8 AND ((state IN ('pending','retry') AND available_at<=$3) OR (state='sending' AND lease_until<=$3)) ORDER BY available_at,id LIMIT 1 FOR UPDATE")
        .bind(home).bind(id).bind(now).fetch_optional(&mut *tx).await?;
    let out = if let Some((target, attempts)) = target {
        let lease = Uuid::new_v4();
        sqlx::query("UPDATE network_alert_push_targets SET state='sending',attempts=attempts+1,lease_id=$3,lease_until=LEAST($4,expires_at) WHERE household_id=$1 AND id=$2")
            .bind(home).bind(target).bind(lease).bind(now+Duration::seconds(30)).execute(&mut *tx).await?;
        Some(Claim {
            home,
            job: id,
            target,
            lease,
            attempts: attempts + 1,
        })
    } else {
        None
    };
    reconcile(&mut tx, home, id, now).await?;
    tx.commit().await?;
    Ok(out)
}

async fn reconcile(
    conn: &mut PgConnection,
    home: Uuid,
    job: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let rows: Vec<(String,DateTime<Utc>)>=sqlx::query_as("SELECT state,CASE WHEN state='sending' THEN lease_until ELSE available_at END AS due FROM network_alert_push_targets WHERE household_id=$1 AND job_id=$2")
        .bind(home).bind(job).fetch_all(&mut *conn).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let active: Vec<_> = rows
        .iter()
        .filter(|(s, _)| matches!(s.as_str(), "pending" | "retry" | "sending"))
        .collect();
    let state = if !active.is_empty() {
        "pending"
    } else if rows.iter().all(|(s, _)| s == "accepted") {
        "delivered"
    } else if rows.iter().all(|(s, _)| s == "cancelled") {
        "cancelled"
    } else if rows.iter().all(|(s, _)| s == "expired") {
        "expired"
    } else {
        "terminal"
    };
    let next = active.iter().map(|(_, t)| *t).min().unwrap_or(now);
    sqlx::query("UPDATE network_alert_outbox SET state=$3,available_at=$4,lease_id=NULL,lease_until=NULL WHERE household_id=$1 AND id=$2 AND state IN ('pending','retry','sending')")
        .bind(home).bind(job).bind(state).bind(next).execute(conn).await?;
    Ok(())
}

/// Subscription material is MVCC-read, never locked after target rows. A
/// concurrent registration can cancel targets without a Sub -> Target -> Sub
/// cycle. The resulting post-check race carries only opaque hints.
async fn current_material(
    conn: &mut PgConnection,
    c: &Claim,
    recipient: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<Material>> {
    let row:Option<(i64,i64,String)>=sqlx::query_as("SELECT subscription_id,material_revision,material_sha256 FROM network_alert_push_targets WHERE household_id=$1 AND job_id=$2 AND id=$3 AND NOT display_revoked AND state='sending' AND lease_id=$4 AND attempts=$5 AND lease_until>$6 AND expires_at>$6")
        .bind(c.home).bind(c.job).bind(c.target).bind(c.lease).bind(c.attempts).bind(now).fetch_optional(&mut *conn).await?;
    let Some((id, revision, digest)) = row else {
        return Ok(None);
    };
    let material:Option<Material>=sqlx::query_as("SELECT id,material_revision,endpoint,p256dh,auth FROM web_push_subscriptions WHERE id=$1 AND user_id=$2 AND material_revision=$3 AND network_notifications_opt_in")
        .bind(id).bind(recipient).bind(revision).fetch_optional(conn).await?;
    Ok(material.filter(|row| row.digest() == digest))
}

pub(super) async fn prepare(
    pool: &PgPool,
    c: &Claim,
) -> anyhow::Result<Option<(WebPushSubscription, Hint)>> {
    let mut tx = pool.begin().await?;
    app::lock_household_users(&mut tx, c.home, &[])
        .await
        .map_err(|_| anyhow::anyhow!("notification authority unavailable"))?;
    let now = clock(&mut tx).await?;
    let out = if let Some(job) = live_job(&mut tx, c.home, c.job, now).await? {
        current_material(&mut tx, c, job.recipient_user_id, now)
            .await?
            .and_then(|m| {
                Hint::new(c.home, c.job, c.target, job.expires_at)
                    .map(|hint| (m.subscription(), hint))
            })
    } else {
        None
    };
    if out.is_none() {
        sqlx::query("UPDATE network_alert_push_targets SET state='cancelled',lease_id=NULL,lease_until=NULL WHERE household_id=$1 AND id=$2 AND lease_id=$3 AND state='sending'")
            .bind(c.home).bind(c.target).bind(c.lease).execute(&mut *tx).await?;
        reconcile(&mut tx, c.home, c.job, now).await?;
    }
    tx.commit().await?;
    Ok(out)
}

pub(super) async fn finish(pool: &PgPool, c: &Claim, result: Outcome) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    app::lock_household_users(&mut tx, c.home, &[])
        .await
        .map_err(|_| anyhow::anyhow!("notification authority unavailable"))?;
    let now = clock(&mut tx).await?;
    let job = live_job(&mut tx, c.home, c.job, now).await?;
    let material = match job {
        Some(ref j) => current_material(&mut tx, c, j.recipient_user_id, now).await?,
        None => None,
    };
    let state = if material.is_none() {
        "cancelled"
    } else {
        match result {
            Outcome::Accepted => "accepted",
            Outcome::Retryable if c.attempts < 8 => "retry",
            Outcome::Expired => "expired",
            _ => "terminal",
        }
    };
    let next = now + Duration::seconds((5_i64 * (1_i64 << c.attempts.min(6))).min(300));
    sqlx::query("UPDATE network_alert_push_targets SET state=$6,available_at=$7,accepted_at=CASE WHEN $6='accepted' THEN $8 ELSE NULL END,lease_id=NULL,lease_until=NULL WHERE household_id=$1 AND job_id=$2 AND id=$3 AND NOT display_revoked AND state='sending' AND lease_id=$4 AND attempts=$5")
        .bind(c.home).bind(c.job).bind(c.target).bind(c.lease).bind(c.attempts).bind(state).bind(next).bind(now).execute(&mut *tx).await?;
    reconcile(&mut tx, c.home, c.job, now).await?;
    tx.commit().await?;
    // Never update a subscription while holding H/job/target locks. A gone
    // provider has rejected this physical channel for every use. Delete only
    // the exact version we sent; a concurrent rekey/reassignment must survive.
    if result == Outcome::Gone {
        if let Some(m) = material {
            sqlx::query("DELETE FROM web_push_subscriptions WHERE id=$1 AND material_revision=$2")
                .bind(m.id)
                .bind(m.material_revision)
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}

pub(crate) struct Handle {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}
impl Handle {
    pub(crate) async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = (&mut self.task).await;
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

pub(crate) fn start(pool: PgPool, sender: Sender, running: Arc<AtomicBool>) -> Handle {
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        struct Running(Arc<AtomicBool>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        running.store(true, Ordering::Release);
        let _running = Running(running);
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut cursor = Uuid::nil();
        loop {
            tokio::select! { _=&mut stopped=>break, _=interval.tick()=>{} }
            for _ in 0..4 {
                let work = async {
                    let Some(home) = next_home(&pool, cursor).await? else {
                        return anyhow::Ok(());
                    };
                    cursor = home;
                    if let Some(c) = claim(&pool, home).await? {
                        if let Some((sub, hint)) = prepare(&pool, &c).await? {
                            let outcome = sender.send(&sub, &hint).await;
                            finish(&pool, &c, outcome).await?;
                        }
                    }
                    Ok(())
                };
                tokio::select! {
                    _=&mut stopped=>return,
                    result=work=>if result.is_err(){tracing::warn!("Network notification delivery unavailable; retrying");break;}
                }
            }
        }
    });
    Handle {
        stop: Some(stop),
        task,
    }
}
