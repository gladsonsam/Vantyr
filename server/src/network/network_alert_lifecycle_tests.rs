//! Slice1 ordinary migration-backed regression SOURCE, not executed here.
//! SQLx applies 0094; fixtures do not recreate the foundation or bypass missing
//! tables. Direct owned rows exercise lifecycle edges, not public approval APIs.

use chrono::{Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{authz::NetworkGrant, service};
use crate::auth::users::db::lifecycle;

async fn account(pool: &PgPool, role: &str) -> Uuid {
    lifecycle::fixture_create(
        pool,
        &Uuid::new_v4().to_string(),
        "owned-no-login",
        role,
        "",
    )
    .await
    .unwrap()
}

struct Fixture {
    pool: PgPool,
    admin: Uuid,
    recipient: Uuid,
    approver: Uuid,
    hid: Uuid,
    foreign_hid: Uuid,
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let admin = account(&pool, "admin").await;
        let recipient = account(&pool, "viewer").await;
        let approver = account(&pool, "admin").await;
        let mut households = Vec::new();
        for _ in 0..2 {
            let hid:Uuid=sqlx::query_scalar("INSERT INTO network_households(name,created_by) VALUES('owned alert lifecycle',$1) RETURNING id")
                .bind(admin).fetch_one(&pool).await.unwrap();
            sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_admin'),($1,$3,'network_events')")
                .bind(hid).bind(admin).bind(recipient).execute(&pool).await.unwrap();
            households.push(hid);
        }
        Self {
            pool,
            admin,
            recipient,
            approver,
            hid: households[0],
            foreign_hid: households[1],
        }
    }

    async fn ledger(&self, hid: Uuid, recipient: Uuid, approver: Uuid, enabled: bool) -> Uuid {
        self.ledger_provider(hid, recipient, approver, enabled, "email")
            .await
    }

    async fn ledger_provider(
        &self,
        hid: Uuid,
        recipient: Uuid,
        approver: Uuid,
        enabled: bool,
        provider: &str,
    ) -> Uuid {
        let binding = Uuid::new_v4();
        // Structural lifecycle fixture: only the two declared live-user FKs.
        sqlx::query("INSERT INTO network_alert_bindings(household_id,id,recipient_user_id,kind,provider_id,approved_by,enabled) VALUES($1,$2,$3,'global_provider',$6,$4,$5)")
            .bind(hid).bind(binding).bind(recipient).bind(approver).bind(enabled).bind(provider).execute(&self.pool).await.unwrap();
        let event = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query("INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until) VALUES($1,'dns','00000000-0000-0000-0000-000000000000',$2,$3,$4,$5)")
            .bind(hid).bind(event).bind("a".repeat(64)).bind(now).bind(now+Duration::days(30)+Duration::seconds(60))
            .execute(&self.pool).await.unwrap();
        for (index, state, error) in [
            (0, "pending", None),
            (1, "retry", Some("retryable")),
            (2, "sending", None),
            (3, "delivered", None),
            (4, "terminal", Some("attempt_limit")),
            (5, "cancelled", Some("rule_deleted")),
            (6, "expired", None),
        ] {
            let history = Uuid::new_v4();
            let payload = json!({"family":"network","version":2,"owned_fixture":history,"matched":{"kind":"domain"},"match_snapshot":{"version":1,"condition":{"kind":"domain","host":"example.test","mode":"suffix"},"outcome":{"kind":"matched","field":"host"}}});
            sqlx::query("INSERT INTO network_alert_history(household_id,id,rule_id,rule_revision,source,source_gateway,event_id,gateway_id,observed_at,received_at,matched_at,expires_at,payload) VALUES($1,$2,$3,1,'dns','00000000-0000-0000-0000-000000000000',$4,$5,$6,$6,$6,$7,$8)")
                .bind(hid).bind(history).bind(Uuid::new_v4()).bind(event).bind(Uuid::new_v4()).bind(now)
                .bind(now+Duration::hours(1)).bind(payload).execute(&self.pool).await.unwrap();
            let lease = (state == "sending").then(Uuid::new_v4);
            let lease_until = lease.map(|_| now + Duration::seconds(30));
            sqlx::query("INSERT INTO network_alert_outbox(household_id,id,history_id,binding_id,state,attempts,available_at,expires_at,lease_id,lease_until,last_error_code) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
                .bind(hid).bind(Uuid::new_v4()).bind(history).bind(binding).bind(state).bind(index+1_i32)
                .bind(now).bind(now+Duration::hours(1)).bind(lease).bind(lease_until).bind(error)
                .execute(&self.pool).await.unwrap();
        }
        binding
    }

    async fn jobs(&self, hid: Uuid) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT to_jsonb(o) FROM network_alert_outbox o WHERE household_id=$1 ORDER BY id",
        )
        .bind(hid)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
    async fn history(&self, hid: Uuid) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT to_jsonb(h) FROM network_alert_history h WHERE household_id=$1 ORDER BY id",
        )
        .bind(hid)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
    async fn observe_cascade(&self) {
        // Owned sequential observation only; no lock-wait/deadlock procedure.
        sqlx::raw_sql("CREATE TABLE owned_alert_cascade_observation(payload jsonb NOT NULL); CREATE FUNCTION owned_alert_capture_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN INSERT INTO owned_alert_cascade_observation(payload) VALUES(to_jsonb(OLD)); RETURN OLD; END; $$; CREATE TRIGGER owned_alert_capture_delete BEFORE DELETE ON network_alert_outbox FOR EACH ROW EXECUTE FUNCTION owned_alert_capture_delete();")
            .execute(&self.pool).await.unwrap();
    }
}

fn assert_cancelled_active(before: &[Value], after: &[Value]) {
    assert_eq!(before.len(), after.len());
    for (old, new) in before.iter().zip(after) {
        if matches!(old["state"].as_str(), Some("pending" | "retry" | "sending")) {
            let mut expected = old.clone();
            expected["state"] = json!("cancelled");
            expected["lease_id"] = Value::Null;
            expected["lease_until"] = Value::Null;
            expected["last_error_code"] = json!("revoked");
            assert_eq!(&expected, new);
        } else {
            assert_eq!(old, new, "first terminal metadata must remain exact");
        }
    }
}

async fn delete_edge_case(pool: PgPool, edge: &str, enabled: bool) {
    let f = Fixture::new(pool).await;
    let (target, recipient, approver) = match edge {
        "recipient" => (f.recipient, f.recipient, f.approver),
        "approver" => (f.approver, f.recipient, f.approver),
        "both" => (f.approver, f.approver, f.approver),
        _ => unreachable!(),
    };
    f.ledger(f.hid, recipient, approver, enabled).await;
    f.observe_cascade().await;
    let old_jobs = f.jobs(f.hid).await;
    let old_history = f.history(f.hid).await;
    let summary = lifecycle::change(&f.pool, f.admin, target, None)
        .await
        .unwrap();
    assert_eq!(summary.alert_jobs_cancelled, 3);
    assert!(
        f.jobs(f.hid).await.is_empty(),
        "binding/job FKs cascade only after cancellation"
    );
    let captured: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM owned_alert_cascade_observation ORDER BY payload->>'id'",
    )
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_cancelled_active(&old_jobs, &captured);
    assert_eq!(
        f.history(f.hid).await,
        old_history,
        "immutable history survives account deletion"
    );
    let live: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE id=$1)")
        .bind(target)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert!(!live);
}

#[sqlx::test]
async fn recipient_only_account_delete_cancels_before_cascade(pool: PgPool) {
    delete_edge_case(pool, "recipient", true).await;
}
#[sqlx::test]
async fn approver_only_account_delete_cancels_before_cascade(pool: PgPool) {
    delete_edge_case(pool, "approver", true).await;
}
#[sqlx::test]
async fn both_user_coordinates_disabled_binding_are_in_delete_closure(pool: PgPool) {
    delete_edge_case(pool, "both", false).await;
}

#[sqlx::test]
async fn approver_demotion_cancels_active_jobs_preserving_terminal_metadata(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    let before = f.jobs(f.hid).await;
    let history = f.history(f.hid).await;
    let result = lifecycle::change(&f.pool, f.admin, f.approver, Some("viewer"))
        .await
        .unwrap();
    assert_eq!(result.alert_jobs_cancelled, 3);
    let after = f.jobs(f.hid).await;
    assert_cancelled_active(&before, &after);
    assert_eq!(f.history(f.hid).await, history);
    let again = lifecycle::change(&f.pool, f.admin, f.approver, Some("viewer"))
        .await
        .unwrap();
    assert_eq!(again.alert_jobs_cancelled, 0);
    assert_eq!(f.jobs(f.hid).await, after);
}

#[sqlx::test]
async fn disabled_approver_binding_is_not_omitted_on_demotion(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, false).await;
    let before = f.jobs(f.hid).await;
    assert_eq!(
        lifecycle::change(&f.pool, f.admin, f.approver, Some("operator"))
            .await
            .unwrap()
            .alert_jobs_cancelled,
        3
    );
    assert_cancelled_active(&before, &f.jobs(f.hid).await);
}

#[sqlx::test]
async fn recipient_role_change_does_not_infer_network_grant_revocation(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    let before = f.jobs(f.hid).await;
    let summary = lifecycle::change(&f.pool, f.admin, f.recipient, Some("operator"))
        .await
        .unwrap();
    assert_eq!(summary.alert_jobs_cancelled, 0);
    assert_eq!(f.jobs(f.hid).await, before);
    let events:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name='network_events')")
        .bind(f.hid).bind(f.recipient).fetch_one(&f.pool).await.unwrap();
    assert!(events);
}

#[sqlx::test]
async fn events_grant_revocation_cancels_only_the_exact_household(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    f.ledger(f.foreign_hid, f.recipient, f.approver, true).await;
    let before = f.jobs(f.hid).await;
    let foreign = f.jobs(f.foreign_hid).await;
    let history = f.history(f.hid).await;
    assert!(
        service::revoke_grant(&f.pool, f.hid, f.admin, f.recipient, NetworkGrant::Events)
            .await
            .unwrap()
    );
    let after = f.jobs(f.hid).await;
    assert_cancelled_active(&before, &after);
    assert_eq!(f.jobs(f.foreign_hid).await, foreign);
    assert_eq!(f.history(f.hid).await, history);
    assert!(
        !service::revoke_grant(&f.pool, f.hid, f.admin, f.recipient, NetworkGrant::Events)
            .await
            .unwrap()
    );
    assert_eq!(f.jobs(f.hid).await, after);
}

#[sqlx::test]
async fn admin_grant_revocation_keeps_last_admin_guard_and_terminal_states(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    sqlx::query(
        "INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_admin')",
    )
    .bind(f.hid)
    .bind(f.recipient)
    .execute(&f.pool)
    .await
    .unwrap();
    let before = f.jobs(f.hid).await;
    assert!(
        service::revoke_grant(&f.pool, f.hid, f.admin, f.recipient, NetworkGrant::Admin)
            .await
            .unwrap()
    );
    let after = f.jobs(f.hid).await;
    assert_cancelled_active(&before, &after);
    // The refused removal must protect active jobs belonging to this exact admin.
    let guarded_binding = f
        .ledger_provider(f.hid, f.admin, f.approver, true, "slack")
        .await;
    let guarded_jobs = f.jobs(f.hid).await;
    let guarded_history = f.history(f.hid).await;
    let guarded_row: Value = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM network_alert_bindings b WHERE household_id=$1 AND id=$2",
    )
    .bind(f.hid)
    .bind(guarded_binding)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(guarded_row["recipient_user_id"], json!(f.admin));
    assert_eq!(
        guarded_jobs
            .iter()
            .filter(|job| job["binding_id"] == json!(guarded_binding)
                && matches!(job["state"].as_str(), Some("pending" | "retry" | "sending")))
            .count(),
        3
    );
    assert!(
        service::revoke_grant(&f.pool, f.hid, f.admin, f.admin, NetworkGrant::Admin)
            .await
            .is_err()
    );
    assert_eq!(f.jobs(f.hid).await, guarded_jobs);
    assert_eq!(
        f.jobs(f.hid)
            .await
            .into_iter()
            .filter(|job| job["binding_id"] != json!(guarded_binding))
            .collect::<Vec<_>>(),
        after
    );
    assert_eq!(f.history(f.hid).await, guarded_history);
    let retained_row: Value = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM network_alert_bindings b WHERE household_id=$1 AND id=$2",
    )
    .bind(f.hid)
    .bind(guarded_binding)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(retained_row, guarded_row);
    let guard:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name='network_admin')")
        .bind(f.hid).bind(f.admin).fetch_one(&f.pool).await.unwrap();
    assert!(guard);
}

#[sqlx::test]
async fn enroll_grant_revocation_does_not_gain_alert_monitoring_semantics(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_enroll')")
        .bind(f.hid).bind(f.recipient).execute(&f.pool).await.unwrap();
    let before = f.jobs(f.hid).await;
    assert!(
        service::revoke_grant(&f.pool, f.hid, f.admin, f.recipient, NetworkGrant::Enroll)
            .await
            .unwrap()
    );
    assert_eq!(f.jobs(f.hid).await, before);
}

async fn approver_only_grant_revocation(pool: PgPool, grant: NetworkGrant, name: &str) {
    let f = Fixture::new(pool).await;
    assert_ne!(f.recipient, f.approver);
    for hid in [f.hid, f.foreign_hid] {
        sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,$3)")
            .bind(hid)
            .bind(f.approver)
            .bind(name)
            .execute(&f.pool)
            .await
            .unwrap();
        f.ledger(hid, f.recipient, f.approver, true).await;
    }
    let jobs = f.jobs(f.hid).await;
    let foreign = f.jobs(f.foreign_hid).await;
    let history = f.history(f.hid).await;
    let foreign_history = f.history(f.foreign_hid).await;
    assert!(
        service::revoke_grant(&f.pool, f.hid, f.admin, f.approver, grant)
            .await
            .unwrap()
    );
    let after = f.jobs(f.hid).await;
    assert_cancelled_active(&jobs, &after);
    assert_eq!(f.jobs(f.foreign_hid).await, foreign);
    assert_eq!(f.history(f.hid).await, history);
    assert_eq!(f.history(f.foreign_hid).await, foreign_history);
    let remaining:Vec<Uuid>=sqlx::query_scalar("SELECT household_id FROM network_grants WHERE user_id=$1 AND grant_name=$2 ORDER BY household_id")
        .bind(f.approver).bind(name).fetch_all(&f.pool).await.unwrap();
    assert_eq!(remaining, vec![f.foreign_hid]);
    let recipient_role: String = sqlx::query_scalar("SELECT role FROM dashboard_users WHERE id=$1")
        .bind(f.recipient)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(recipient_role, "viewer");
    let recipient_events:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name='network_events')")
        .bind(f.hid).bind(f.recipient).fetch_one(&f.pool).await.unwrap();
    assert!(recipient_events);
    assert!(
        !service::revoke_grant(&f.pool, f.hid, f.admin, f.approver, grant)
            .await
            .unwrap()
    );
    assert_eq!(f.jobs(f.hid).await, after);
    assert_eq!(f.jobs(f.foreign_hid).await, foreign);
}

#[sqlx::test]
async fn approver_only_admin_grant_revocation_is_household_scoped(pool: PgPool) {
    approver_only_grant_revocation(pool, NetworkGrant::Admin, "network_admin").await;
}

#[sqlx::test]
async fn approver_only_events_grant_revocation_is_household_scoped(pool: PgPool) {
    approver_only_grant_revocation(pool, NetworkGrant::Events, "network_events").await;
}

#[sqlx::test]
async fn late_account_delete_failure_rolls_back_cancellation_and_cascades(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let binding = f.ledger(f.hid, f.recipient, f.approver, true).await;
    let jobs = f.jobs(f.hid).await;
    let history = f.history(f.hid).await;
    sqlx::raw_sql("CREATE FUNCTION owned_alert_reject_user_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned alert rollback fixture'; END; $$; CREATE TRIGGER owned_alert_reject_user_delete BEFORE DELETE ON dashboard_users FOR EACH ROW EXECUTE FUNCTION owned_alert_reject_user_delete();")
        .execute(&f.pool).await.unwrap();
    assert!(lifecycle::change(&f.pool, f.admin, f.recipient, None)
        .await
        .is_err());
    assert_eq!(f.jobs(f.hid).await, jobs);
    assert_eq!(f.history(f.hid).await, history);
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM network_alert_bindings WHERE household_id=$1 AND id=$2)",
    )
    .bind(f.hid)
    .bind(binding)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(live);
}

#[sqlx::test]
async fn after_outbox_cascade_delete_failure_restores_account_and_alert_state(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let binding = f.ledger(f.hid, f.recipient, f.approver, true).await;
    let jobs = f.jobs(f.hid).await;
    let history = f.history(f.hid).await;
    let account: Value =
        sqlx::query_scalar("SELECT to_jsonb(u) FROM dashboard_users u WHERE id=$1")
            .bind(f.recipient)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    let binding_row: Value = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM network_alert_bindings b WHERE household_id=$1 AND id=$2",
    )
    .bind(f.hid)
    .bind(binding)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let grants:Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(g) FROM network_grants g WHERE user_id=$1 ORDER BY household_id,grant_name")
        .bind(f.recipient).fetch_all(&f.pool).await.unwrap();
    // Sequence calls survive transaction rollback and prove this AFTER DELETE
    // callback saw both actual FK cascade deletion and prior active-job cancellation.
    // No row is deleted directly by this fixture; lifecycle deletes the user.
    sqlx::raw_sql("CREATE SEQUENCE owned_alert_after_delete_seen; CREATE SEQUENCE owned_alert_prior_cancel_seen; CREATE FUNCTION owned_alert_fail_after_cascade() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM nextval('owned_alert_after_delete_seen'); IF OLD.state='cancelled' AND OLD.last_error_code='revoked' THEN PERFORM nextval('owned_alert_prior_cancel_seen'); RAISE EXCEPTION 'owned alert after outbox cascade delete failure'; END IF; RETURN OLD; END; $$; CREATE TRIGGER owned_alert_fail_after_cascade AFTER DELETE ON network_alert_outbox FOR EACH ROW EXECUTE FUNCTION owned_alert_fail_after_cascade();")
        .execute(&f.pool).await.unwrap();
    assert!(lifecycle::change(&f.pool, f.admin, f.recipient, None)
        .await
        .is_err());
    let deleted: bool = sqlx::query_scalar("SELECT is_called FROM owned_alert_after_delete_seen")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert!(deleted);
    let cancelled: bool = sqlx::query_scalar("SELECT is_called FROM owned_alert_prior_cancel_seen")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert!(cancelled);
    let restored_account: Value =
        sqlx::query_scalar("SELECT to_jsonb(u) FROM dashboard_users u WHERE id=$1")
            .bind(f.recipient)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(restored_account, account);
    let restored_binding: Value = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM network_alert_bindings b WHERE household_id=$1 AND id=$2",
    )
    .bind(f.hid)
    .bind(binding)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(restored_binding, binding_row);
    let restored_grants:Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(g) FROM network_grants g WHERE user_id=$1 ORDER BY household_id,grant_name")
        .bind(f.recipient).fetch_all(&f.pool).await.unwrap();
    assert_eq!(restored_grants, grants);
    assert_eq!(
        f.jobs(f.hid).await,
        jobs,
        "rollback restores active leases and all first-terminal metadata exactly"
    );
    assert_eq!(
        f.history(f.hid).await,
        history,
        "immutable history survives failed cascade exactly"
    );
}

#[sqlx::test]
async fn grant_delete_rolls_back_if_alert_cancellation_fails(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    let jobs = f.jobs(f.hid).await;
    let history = f.history(f.hid).await;
    sqlx::raw_sql("CREATE FUNCTION owned_alert_reject_cancel() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned alert cancellation fixture'; END; $$; CREATE TRIGGER owned_alert_reject_cancel BEFORE UPDATE ON network_alert_outbox FOR EACH ROW WHEN (NEW.state='cancelled') EXECUTE FUNCTION owned_alert_reject_cancel();")
        .execute(&f.pool).await.unwrap();
    assert!(
        service::revoke_grant(&f.pool, f.hid, f.admin, f.recipient, NetworkGrant::Events)
            .await
            .is_err()
    );
    assert_eq!(f.jobs(f.hid).await, jobs);
    assert_eq!(f.history(f.hid).await, history);
    let live:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name='network_events')")
        .bind(f.hid).bind(f.recipient).fetch_one(&f.pool).await.unwrap();
    assert!(live);
}

#[sqlx::test]
async fn later_invalidation_cannot_replace_first_cancelled_metadata(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    lifecycle::change(&f.pool, f.admin, f.approver, Some("viewer"))
        .await
        .unwrap();
    let first = f.jobs(f.hid).await;
    service::revoke_grant(&f.pool, f.hid, f.admin, f.recipient, NetworkGrant::Events)
        .await
        .unwrap();
    assert_eq!(f.jobs(f.hid).await, first);
}

#[sqlx::test]
async fn household_attribution_is_not_alert_recipient_authority(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ledger(f.hid, f.recipient, f.approver, true).await;
    let target = account(&f.pool, "viewer").await;
    sqlx::query("UPDATE network_households SET created_by=$2 WHERE id=$1")
        .bind(f.hid)
        .bind(target)
        .execute(&f.pool)
        .await
        .unwrap();
    let jobs = f.jobs(f.hid).await;
    let history = f.history(f.hid).await;
    assert_eq!(
        lifecycle::change(&f.pool, f.admin, target, None)
            .await
            .unwrap()
            .alert_jobs_cancelled,
        0
    );
    assert_eq!(f.jobs(f.hid).await, jobs);
    assert_eq!(f.history(f.hid).await, history);
}

#[sqlx::test]
async fn migration_has_only_two_declared_user_edges_and_both_indexes(pool: PgPool) {
    let columns:Vec<String>=sqlx::query_scalar("SELECT a.attname::text FROM pg_constraint c JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=ANY(c.conkey) WHERE c.contype='f' AND c.confrelid='dashboard_users'::regclass AND c.conrelid::regclass::text LIKE 'network_alert_%' ORDER BY a.attname")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(columns, vec!["approved_by", "recipient_user_id"]);
    let indexes:Vec<String>=sqlx::query_scalar("SELECT indexdef FROM pg_indexes WHERE schemaname='public' AND tablename='network_alert_bindings' AND indexname IN ('network_alert_bindings_recipient_household','network_alert_bindings_approver_household') ORDER BY indexname")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(indexes.len(), 2);
    assert!(indexes
        .iter()
        .any(|s| s.contains("(recipient_user_id, household_id)")));
    assert!(indexes.iter().any(
        |s| s.contains("(approved_by, household_id)") && s.contains("approved_by IS NOT NULL")
    ));
    let foreign_keys:i64=sqlx::query_scalar("SELECT count(*) FROM pg_constraint WHERE contype='f' AND conrelid='network_alert_history'::regclass AND confrelid='dashboard_users'::regclass")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(foreign_keys, 0);
    assert!(!super::network_alert_service::EXTERNAL_DELIVERY_ENABLED);
}

#[sqlx::test(migrations = false)]
async fn forward_0094_and_account_delete_preserve_0093_policy_history(pool: PgPool) {
    let all = sqlx::migrate!("./migrations");
    let before = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|migration| migration.version < 94)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    before.run(&pool).await.unwrap();
    // Old migrated schema only: no alert helper or schema-absence bypass.
    let actor:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES($1,'owned-no-login','admin') RETURNING id")
        .bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
    let publisher:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES($1,'owned-no-login','viewer') RETURNING id")
        .bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
    let hid:Uuid=sqlx::query_scalar("INSERT INTO network_households(name,created_by) VALUES('owned 0094 upgrade',$1) RETURNING id")
        .bind(actor).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO network_policies(household_id,revision,schema_version,body,body_sha256,source_kind,published_at,published_by) VALUES($1,1,1,$2,$3,'publish',NOW(),$4)")
        .bind(hid).bind(b"owned historical structure, not public policy".as_slice()).bind("a".repeat(64)).bind(publisher).execute(&pool).await.unwrap();
    let original: Value = sqlx::query_scalar(
        "SELECT to_jsonb(p) FROM network_policies p WHERE household_id=$1 AND revision=1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    all.run(&pool).await.unwrap();
    let migrated: Value = sqlx::query_scalar(
        "SELECT to_jsonb(p) FROM network_policies p WHERE household_id=$1 AND revision=1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(migrated, original);
    lifecycle::change(&pool, actor, publisher, None)
        .await
        .unwrap();
    let deleted: Value = sqlx::query_scalar(
        "SELECT to_jsonb(p) FROM network_policies p WHERE household_id=$1 AND revision=1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(deleted, original);
    let alert_tables:i64=sqlx::query_scalar("SELECT count(*) FROM information_schema.tables WHERE table_schema='public' AND table_name IN ('network_alert_bindings','network_alert_rules','network_alert_admissions','network_alert_evaluations','network_alert_cooldowns','network_alert_history','network_alert_outbox')")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(alert_tables, 7);
}

#[sqlx::test]
async fn last_platform_admin_guard_prevents_approver_job_cancellation(pool: PgPool) {
    let f = Fixture::new(pool).await;
    // Leave only the actor as platform admin, then try to demote that approver.
    lifecycle::change(&f.pool, f.admin, f.approver, Some("viewer"))
        .await
        .unwrap();
    f.ledger(f.hid, f.recipient, f.admin, true).await;
    let jobs = f.jobs(f.hid).await;
    let history = f.history(f.hid).await;
    assert!(lifecycle::change(&f.pool, f.admin, f.admin, Some("viewer"))
        .await
        .is_err());
    assert_eq!(f.jobs(f.hid).await, jobs);
    assert_eq!(f.history(f.hid).await, history);
    let role: String = sqlx::query_scalar("SELECT role FROM dashboard_users WHERE id=$1")
        .bind(f.admin)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(role, "admin");
}
