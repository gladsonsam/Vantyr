//! Alert rule, admission and history storage against a real migrated database.
//! Each test owns its disposable SQLx database, clock, identities and values.
//! No provider, real notification, socket client or reporting worker is used.

use super::network_alert_db as db;
use super::network_alert_dto::*;
use super::network_alert_service::*;
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn clock() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-28T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}
struct Fixture {
    pool: PgPool,
    hid: Uuid,
    admin: Uuid,
    recipient: Uuid,
    outsider: Uuid,
    dns: Uuid,
    proxy: Uuid,
    device: Uuid,
}
impl Fixture {
    async fn new(pool: PgPool) -> Self {
        for (user, role) in [(id(10), "admin"), (id(11), "viewer"), (id(12), "operator")] {
            sqlx::query("INSERT INTO dashboard_users(id,username,password_hash,role) VALUES($1,$2,'owned-fixture-no-login',$3)")
                .bind(user).bind(format!("owned-{user}")).bind(role).execute(&pool).await.unwrap();
        }
        for hid in [id(1), id(2)] {
            sqlx::query("INSERT INTO network_households(id,name) VALUES($1,'owned household')")
                .bind(hid)
                .execute(&pool)
                .await
                .unwrap();
        }
        for (user, grant) in [
            (id(10), "network_admin"),
            (id(11), "network_events"),
            (id(12), "network_enroll"),
        ] {
            sqlx::query(
                "INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,$3)",
            )
            .bind(id(1))
            .bind(user)
            .bind(grant)
            .execute(&pool)
            .await
            .unwrap();
        }
        for (gateway, kind) in [(id(20), "dns"), (id(21), "proxy"), (id(22), "dns")] {
            sqlx::query("INSERT INTO network_gateways(id,household_id,kind,label,created_by) VALUES($1,$2,$3,'owned gateway',$4)")
                .bind(gateway).bind(id(1)).bind(kind).bind(id(10)).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO network_devices(id,household_id,canonical_key,label) VALUES($1,$2,'owned-device','owned device')")
            .bind(id(30)).bind(id(1)).execute(&pool).await.unwrap();
        Self {
            pool,
            hid: id(1),
            admin: id(10),
            recipient: id(11),
            outsider: id(12),
            dns: id(20),
            proxy: id(21),
            device: id(30),
        }
    }
    async fn locked(&self, hid: Uuid) -> (Transaction<'_, Postgres>, PrelockedHousehold) {
        let mut tx = self.pool.begin().await.unwrap();
        // This owned operation needs no global advisory lock or dashboard
        // origins. Conforming prefix: sorted households FIRST, then users,
        // then (empty) sorted origins, then downstream alert routines.
        let _: Uuid =
            sqlx::query_scalar("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
                .bind(hid)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let _: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dashboard_users WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        )
        .bind(&[self.admin, self.recipient, self.outsider][..])
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        let ctx = PrelockedHousehold::after_caller_locks(
            &mut tx,
            hid,
            &[self.admin, self.recipient, self.outsider],
        )
        .await
        .unwrap();
        (tx, ctx)
    }
    async fn configured(&self, cooldown: u32) -> (Uuid, Uuid) {
        let (mut tx, ctx) = self.locked(self.hid).await;
        let existing:Option<Uuid>=sqlx::query_scalar("SELECT id FROM network_alert_bindings WHERE household_id=$1 AND recipient_user_id=$2 AND kind='user_push' AND provider_id='web_push'")
            .bind(self.hid).bind(self.recipient).fetch_optional(&mut *tx).await.unwrap();
        let binding = match existing {
            Some(id) => id,
            None => create_binding(
                &mut tx,
                &ctx,
                self.admin,
                self.recipient,
                BindingDestination::UserPush,
            )
            .await
            .unwrap(),
        };
        let (rule, _) = save_rule(
            &mut tx,
            &ctx,
            self.admin,
            None,
            settings(vec![binding], cooldown),
            clock(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        (rule, binding)
    }
    fn observation(&self, event: Uuid, at: DateTime<Utc>) -> RetainedAdmission {
        RetainedAdmission {
            source_key: NetworkSourceKey::Dns {
                household_id: self.hid,
                event_id: event,
            },
            gateway_id: self.dns,
            device_id: None,
            observation: RetainedObservation::Dns {
                host: "news.example.test".into(),
            },
            decision: ObservedDecision::Allowed,
            category: CategoryEvidence::Unknown,
            observed_at: at,
            received_at: at,
            expires_at: at + Duration::days(7),
            payload_sha256: "a".repeat(64),
        }
    }
    async fn admit(&self, event: Uuid, at: DateTime<Utc>) -> AdmissionOutcome {
        let (mut tx, ctx) = self.locked(self.hid).await;
        let result = admit_observation(&mut tx, &ctx, &self.observation(event, at), at)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        result
    }
}
fn settings(bindings: Vec<Uuid>, cooldown: u32) -> ValidatedNetworkRule {
    validate_rule(NetworkRuleWrite {
        family: AlertFamily::Network,
        name: "owned domain alert".into(),
        enabled: true,
        scope: NetworkScope::Household {},
        condition: NetworkCondition::Domain {
            host: "example.test".into(),
            mode: DomainMode::Suffix,
        },
        cooldown_secs: cooldown,
        recipient_binding_ids: bindings,
    })
    .unwrap()
}

#[sqlx::test]
async fn household_crud_cas_exact_grants_and_count_limit(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (mut tx, ctx) = f.locked(f.hid).await;
    assert!(matches!(
        save_rule(
            &mut tx,
            &ctx,
            f.outsider,
            None,
            settings(vec![], 300),
            clock()
        )
        .await,
        Err(StoreError::Forbidden)
    ));
    let (rule, revision) = save_rule(&mut tx, &ctx, f.admin, None, settings(vec![], 300), clock())
        .await
        .unwrap();
    assert_eq!(revision, 1);
    assert_eq!(
        save_rule(
            &mut tx,
            &ctx,
            f.admin,
            Some((rule, 1)),
            settings(vec![], 0),
            clock()
        )
        .await
        .unwrap(),
        (rule, 2)
    );
    assert!(matches!(
        save_rule(
            &mut tx,
            &ctx,
            f.admin,
            Some((rule, 1)),
            settings(vec![], 0),
            clock()
        )
        .await,
        Err(StoreError::Conflict(_))
    ));
    for _ in 1..MAX_RULES_PER_HOUSEHOLD {
        save_rule(&mut tx, &ctx, f.admin, None, settings(vec![], 300), clock())
            .await
            .unwrap();
    }
    assert!(matches!(
        save_rule(&mut tx, &ctx, f.admin, None, settings(vec![], 300), clock()).await,
        Err(StoreError::Capacity(_))
    ));
    sqlx::query("DELETE FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name='network_admin'")
        .bind(f.hid).bind(f.admin).execute(&mut *tx).await.unwrap();
    assert!(matches!(
        delete_rule(&mut tx, &ctx, f.admin, rule, 2).await,
        Err(StoreError::Forbidden)
    ));
    tx.commit().await.unwrap();
    let (mut other, other_ctx) = f.locked(id(2)).await;
    assert!(matches!(
        save_rule(
            &mut other,
            &other_ctx,
            f.admin,
            Some((rule, 2)),
            settings(vec![], 300),
            clock()
        )
        .await,
        Err(StoreError::Forbidden)
    ));
}

#[sqlx::test]
async fn binding_approval_device_membership_and_prelocks_are_not_inferred(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (mut tx, ctx) = f.locked(f.hid).await;
    assert!(matches!(
        create_binding(
            &mut tx,
            &ctx,
            f.admin,
            f.outsider,
            BindingDestination::UserPush
        )
        .await,
        Err(StoreError::Forbidden)
    ));
    let global = create_binding(
        &mut tx,
        &ctx,
        f.admin,
        f.recipient,
        BindingDestination::GlobalProvider {
            provider_id: "webhook".into(),
            approved_by: f.admin,
        },
    )
    .await
    .unwrap();
    // The approver is a coordinate too, so account changes lock both people.
    assert_eq!(
        db::household_user_coordinates(&mut tx, f.hid)
            .await
            .unwrap(),
        vec![f.admin, f.recipient]
    );
    assert!(matches!(
        create_binding(
            &mut tx,
            &ctx,
            f.admin,
            f.recipient,
            BindingDestination::GlobalProvider {
                provider_id: "https://evil.test".into(),
                approved_by: f.admin
            }
        )
        .await,
        Err(StoreError::Forbidden)
    ));
    sqlx::query(
        "INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_admin')",
    )
    .bind(f.hid)
    .bind(f.outsider)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        create_binding(
            &mut tx,
            &ctx,
            f.outsider,
            f.recipient,
            BindingDestination::GlobalProvider {
                provider_id: "email".into(),
                approved_by: f.admin
            }
        )
        .await,
        Err(StoreError::Forbidden)
    ));
    let absent = PrelockedHousehold::after_caller_locks(&mut tx, f.hid, &[f.admin])
        .await
        .unwrap();
    assert!(matches!(
        save_rule(
            &mut tx,
            &absent,
            f.admin,
            None,
            settings(vec![global], 300),
            clock()
        )
        .await,
        Err(StoreError::Invalid(_))
    ));
    let mut scoped = settings(vec![], 300).settings().clone();
    scoped.scope = NetworkScope::Device { device_id: id(999) };
    assert!(matches!(
        save_rule(
            &mut tx,
            &ctx,
            f.admin,
            None,
            validate_rule(scoped.clone()).unwrap(),
            clock()
        )
        .await,
        Err(StoreError::Invalid(_))
    ));
    scoped.scope = NetworkScope::Device {
        device_id: f.device,
    };
    save_rule(
        &mut tx,
        &ctx,
        f.admin,
        None,
        validate_rule(scoped).unwrap(),
        clock(),
    )
    .await
    .unwrap();
}

#[sqlx::test]
async fn durable_cooldown_zero_boundary_and_unknown_device_bucket(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (rule, binding) = f.configured(300).await;
    assert!(matches!(
        f.admit(id(100), clock()).await,
        AdmissionOutcome::Novel { alerts: 1, .. }
    ));
    assert!(matches!(
        f.admit(id(101), clock() + Duration::seconds(299)).await,
        AdmissionOutcome::Novel { alerts: 0, .. }
    ));
    assert!(matches!(
        f.admit(id(102), clock() + Duration::seconds(300)).await,
        AdmissionOutcome::Novel { alerts: 1, .. }
    ));
    let (mut tx, ctx) = f.locked(f.hid).await;
    save_rule(
        &mut tx,
        &ctx,
        f.admin,
        Some((rule, 1)),
        settings(vec![binding], 0),
        clock(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(matches!(
        f.admit(id(103), clock() + Duration::seconds(301)).await,
        AdmissionOutcome::Novel { alerts: 1, .. }
    ));
    assert!(matches!(
        f.admit(id(104), clock() + Duration::seconds(301)).await,
        AdmissionOutcome::Novel { alerts: 1, .. }
    ));
}

#[sqlx::test]
async fn tombstones_thirty_day_boundary_and_hard_cap_backpressure(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (mut tx, ctx) = f.locked(f.hid).await;
    let mut boundary = f.observation(id(100), clock());
    boundary.observed_at = clock() - Duration::days(30);
    boundary.expires_at = clock() + Duration::seconds(1);
    // A source already outside its privacy deadline cannot create history.
    assert!(matches!(
        admit_observation(&mut tx, &ctx, &boundary, clock()).await,
        Err(StoreError::Invalid(_))
    ));
    // Use current observed time to prove tombstone expiry and cap without URLs.
    admit_observation(&mut tx, &ctx, &f.observation(id(100), clock()), clock())
        .await
        .unwrap();
    let expiry: DateTime<Utc> = sqlx::query_scalar(
        "SELECT dedupe_until FROM network_alert_admissions WHERE household_id=$1",
    )
    .bind(f.hid)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(expiry, clock() + Duration::days(30) + Duration::seconds(60));
    // Together with the admission above: one full prune batch and two more rows.
    let batch = i64::try_from(db::ADMISSION_PRUNE_BATCH).unwrap();
    sqlx::query("INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until) SELECT $1,'dns','00000000-0000-0000-0000-000000000000',gen_random_uuid(),repeat('a',64),$2,$3 FROM generate_series(1,$4)")
        .bind(f.hid).bind(clock()).bind(expiry).bind(batch + 1).execute(&mut *tx).await.unwrap();
    // Reach the cap through the usage counter instead of ten million rows.
    sqlx::query("UPDATE network_alert_usage SET admissions=$2 WHERE household_id=$1")
        .bind(f.hid)
        .bind(MAX_ADMISSIONS)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        admit_observation(&mut tx, &ctx, &f.observation(id(101), clock()), clock()).await,
        Err(StoreError::Capacity("admission tombstone cap"))
    ));
    assert_eq!(
        db::counts(&mut tx, f.hid).await.unwrap().admissions,
        MAX_ADMISSIONS
    );
    let forgotten = clock() + guard_lifetime("dns");
    assert_eq!(
        db::prune_expired_admissions(&mut tx, f.hid, "dns", forgotten - Duration::microseconds(1))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        db::prune_expired_admissions(&mut tx, f.hid, "dns", forgotten)
            .await
            .unwrap(),
        db::ADMISSION_PRUNE_BATCH
    );
    assert_eq!(
        db::prune_expired_admissions(&mut tx, f.hid, "dns", forgotten)
            .await
            .unwrap(),
        2
    );
}

#[sqlx::test]
async fn rule_delete_and_grant_revocation_cancel_pending_delivery(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (rule, _) = f.configured(0).await;
    f.admit(id(100), clock()).await;
    let (mut tx, ctx) = f.locked(f.hid).await;
    delete_rule(&mut tx, &ctx, f.admin, rule, 1).await.unwrap();
    db::cancel_ineligible_jobs(&mut tx, f.hid, clock())
        .await
        .unwrap();
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM network_alert_outbox WHERE household_id=$1 AND state IN ('pending','retry','sending')")
        .bind(f.hid).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(active, 0);
    let state: String =
        sqlx::query_scalar("SELECT state FROM network_alert_outbox WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(state, "cancelled");
    assert_eq!(db::counts(&mut tx, f.hid).await.unwrap().history, 1);
    tx.commit().await.unwrap();
    let (_, binding) = f.configured(0).await;
    f.admit(id(101), clock()).await;
    let (mut tx, _) = f.locked(f.hid).await;
    sqlx::query("DELETE FROM network_grants WHERE household_id=$1 AND user_id=$2")
        .bind(f.hid)
        .bind(f.recipient)
        .execute(&mut *tx)
        .await
        .unwrap();
    db::cancel_ineligible_jobs(&mut tx, f.hid, clock())
        .await
        .unwrap();
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM network_alert_outbox WHERE household_id=$1 AND state IN ('pending','retry','sending')")
        .bind(f.hid).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(active, 0);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM network_alert_outbox WHERE household_id=$1 AND binding_id=$2",
    )
    .bind(f.hid)
    .bind(binding)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(state, "cancelled");
}

#[sqlx::test]
async fn history_reads_require_exact_household_events_or_admin_and_retained_deadline(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.configured(0).await;
    f.admit(id(100), clock()).await;
    let (mut tx, ctx) = f.locked(f.hid).await;
    let before = clock() + Duration::days(1);
    assert_eq!(
        read_history(
            &mut tx,
            &ctx,
            f.recipient,
            before,
            Uuid::from_u128(u128::MAX),
            clock(),
            50
        )
        .await
        .unwrap()
        .len(),
        1
    );
    assert!(matches!(
        read_history(
            &mut tx,
            &ctx,
            f.outsider,
            before,
            Uuid::from_u128(u128::MAX),
            clock(),
            50
        )
        .await,
        Err(StoreError::Forbidden)
    ));
    assert!(
        read_history(&mut tx, &ctx, f.admin, before, Uuid::nil(), clock(), 201)
            .await
            .is_err()
    );
    assert_eq!(
        read_history(
            &mut tx,
            &ctx,
            f.admin,
            before,
            Uuid::from_u128(u128::MAX),
            clock() + Duration::days(8),
            50
        )
        .await
        .unwrap()
        .len(),
        0
    );
}

#[sqlx::test]
async fn capacity_failure_rolls_back_earlier_rule_firings(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (mut tx, ctx) = f.locked(f.hid).await;
    for _ in 0..2 {
        save_rule(&mut tx, &ctx, f.admin, None, settings(vec![], 300), clock())
            .await
            .unwrap();
    }
    // One history slot is left. The admission matches two rules, so the second
    // firing hits the cap and must take the first one back with it.
    sqlx::query("UPDATE network_alert_usage SET history=$2 WHERE household_id=$1")
        .bind(f.hid)
        .bind(MAX_HISTORY - 1)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        admit_observation(&mut tx, &ctx, &f.observation(id(100), clock()), clock()).await,
        Err(StoreError::Capacity(_))
    ));
    let counts = db::counts(&mut tx, f.hid).await.unwrap();
    assert_eq!(
        (
            counts.admissions,
            counts.history,
            counts.cooldowns,
            counts.evaluations
        ),
        (0, MAX_HISTORY - 1, 0, 0)
    );
}

#[sqlx::test]
async fn lock_context_is_only_valid_in_its_own_live_transaction(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let no_transaction = "alert context requires an active transaction";
    let other_transaction = "alert context belongs to another transaction";
    let not_live = "alert context coordinates are no longer live";

    let mut conn = f.pool.acquire().await.unwrap();
    assert!(matches!(
        PrelockedHousehold::after_caller_locks(&mut conn, f.hid, &[f.admin]).await,
        Err(StoreError::Invalid(reason)) if reason == no_transaction
    ));
    drop(conn);

    // Another transaction is refused before it writes anything.
    let (mut owner, ctx) = f.locked(f.hid).await;
    let mut other = f.pool.begin().await.unwrap();
    assert!(matches!(
        save_rule(&mut other, &ctx, f.admin, None, settings(vec![], 0), clock()).await,
        Err(StoreError::Invalid(reason)) if reason == other_transaction
    ));
    assert_eq!(db::counts(&mut other, f.hid).await.unwrap().rules, 0);
    other.rollback().await.unwrap();
    save_rule(
        &mut owner,
        &ctx,
        f.admin,
        None,
        settings(vec![], 0),
        clock(),
    )
    .await
    .unwrap();
    owner.commit().await.unwrap();

    // After the commit the context is dead, with or without a transaction.
    let mut conn = f.pool.acquire().await.unwrap();
    assert!(matches!(
        ctx.validate(&mut conn).await,
        Err(StoreError::Invalid(reason)) if reason == no_transaction
    ));
    drop(conn);
    let (mut tx, fresh) = f.locked(f.hid).await;
    assert!(matches!(
        read_rules(&mut tx, &ctx, f.admin).await,
        Err(StoreError::Invalid(reason)) if reason == other_transaction
    ));
    assert_eq!(read_rules(&mut tx, &fresh, f.admin).await.unwrap().len(), 1);

    // An absent household or account is refused, also when it disappears later.
    for (household, user) in [(id(999), f.admin), (f.hid, id(999))] {
        assert!(matches!(
            PrelockedHousehold::after_caller_locks(&mut tx, household, &[user]).await,
            Err(StoreError::Invalid(reason)) if reason == not_live
        ));
    }
    sqlx::query("DELETE FROM dashboard_users WHERE id=$1")
        .bind(f.outsider)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        read_rules(&mut tx, &fresh, f.admin).await,
        Err(StoreError::Invalid(reason)) if reason == not_live
    ));
}

#[sqlx::test]
async fn immutable_typed_match_snapshots_survive_rule_edit_and_deletion(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let conditions = vec![
        NetworkCondition::Keyword {
            target: KeywordTarget::Host,
            pattern: "example".into(),
            match_mode: LiteralMode::Substring,
            case_insensitive: true,
        },
        NetworkCondition::Keyword {
            target: KeywordTarget::ObservablePath,
            pattern: "feed".into(),
            match_mode: LiteralMode::Substring,
            case_insensitive: false,
        },
        NetworkCondition::Domain {
            host: "example.test".into(),
            mode: DomainMode::Suffix,
        },
        NetworkCondition::Path {
            host: "news.example.test".into(),
            path: "/feed".into(),
            mode: PathMode::SegmentPrefix,
        },
        NetworkCondition::Url {
            origin: "https://news.example.test".into(),
            path: "/feed/x".into(),
            mode: PathMode::Exact,
        },
        NetworkCondition::BlockedCategory {
            category_key: "adult".into(),
        },
    ];
    let expected_matched = [
        json!({"kind":"keyword","target":"host","pattern":"example"}),
        json!({"kind":"keyword","target":"observable_path","pattern":"feed"}),
        json!({"kind":"domain"}),
        json!({"kind":"path"}),
        json!({"kind":"url"}),
        json!({"kind":"blocked_category","category_key":"adult"}),
    ];
    let fields = [
        "host",
        "observable_path",
        "host",
        "observable_path",
        "url",
        "blocked_category",
    ];
    let (mut tx, ctx) = f.locked(f.hid).await;
    let mut rules = Vec::new();
    for condition in &conditions {
        let mut candidate = settings(vec![], 0).settings().clone();
        candidate.condition = condition.clone();
        rules.push(
            save_rule(
                &mut tx,
                &ctx,
                f.admin,
                None,
                validate_rule(candidate).unwrap(),
                clock(),
            )
            .await
            .unwrap()
            .0,
        );
    }
    let mut event = f.observation(id(100), clock());
    event.source_key = NetworkSourceKey::Proxy {
        household_id: f.hid,
        gateway_id: f.proxy,
        event_id: id(100),
    };
    event.gateway_id = f.proxy;
    event.observation = RetainedObservation::Http {
        visibility: HttpVisibility::InspectedHttps,
        host: "news.example.test".into(),
        origin: "https://news.example.test".into(),
        path: RetainedPath::Available("/feed/x".into()),
    };
    event.decision = ObservedDecision::Blocked;
    event.category = CategoryEvidence::Known {
        provenance: ServerCategoryEvidence::from_server_classifier(
            "adult".into(),
            "owned-classifier".into(),
            1,
            "owned-entry".into(),
            CategoryBasis::SafeUrlPrefix,
        )
        .unwrap(),
    };
    assert_eq!(
        admit_observation(&mut tx, &ctx, &event, clock())
            .await
            .unwrap(),
        AdmissionOutcome::Novel {
            evaluations: 6,
            alerts: 6,
            jobs: 0
        }
    );
    let mut snapshots = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        let payload: serde_json::Value = sqlx::query_scalar(
            "SELECT payload FROM network_alert_history WHERE household_id=$1 AND rule_id=$2",
        )
        .bind(f.hid)
        .bind(rule)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(payload["version"], json!(2));
        assert_eq!(payload["matched"], expected_matched[index]);
        assert_eq!(
            payload["match_snapshot"],
            json!({"version":1,"condition":conditions[index],"outcome":{"kind":"matched","field":fields[index]}})
        );
        snapshots.push(payload);
        save_rule(
            &mut tx,
            &ctx,
            f.admin,
            Some((*rule, 1)),
            settings(vec![], 0),
            clock(),
        )
        .await
        .unwrap();
        let after_edit: serde_json::Value = sqlx::query_scalar(
            "SELECT payload FROM network_alert_history WHERE household_id=$1 AND rule_id=$2",
        )
        .bind(f.hid)
        .bind(rule)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(after_edit, snapshots[index]);
        delete_rule(&mut tx, &ctx, f.admin, *rule, 2).await.unwrap();
        let after_delete: serde_json::Value = sqlx::query_scalar(
            "SELECT payload FROM network_alert_history WHERE household_id=$1 AND rule_id=$2",
        )
        .bind(f.hid)
        .bind(rule)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(after_delete, snapshots[index]);
    }
}
