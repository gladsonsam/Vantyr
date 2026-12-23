//! SOURCE ONLY. Owned migrated retention/catalog/cutover fixtures, UNRUN.
use super::network_alert_intake_tests::Fixture;
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test]
async fn dns_immediately_age_pruned_source_keeps_no_guard_and_spends_no_cooldown(pool: PgPool) {
    let f = Fixture::new(pool).await;
    sqlx::query("UPDATE network_alert_rules SET body=jsonb_set(body,'{cooldown_secs}','300') WHERE household_id=$1 AND id=$2").bind(f.hid).bind(f.rule).execute(&f.pool).await.unwrap();
    // Outside every configured retention <=30 only at the hard boundary is not
    // deterministic; use the actual clamped config, without changing process env.
    let days = super::dns_events_retention::DnsEventRetention::from_env()
        .clamped()
        .max_age_days;
    assert!(
        days < 30,
        "owned gate requires the ordinary retention setting below hard max; no silent test skip"
    );
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now() - Duration::days(days) - Duration::hours(1),
    )]))
    .await
    .unwrap();
    let s = f.snapshot().await;
    assert!(s["dns"].as_array().unwrap().is_empty());
    assert!(s["guard"].as_array().unwrap().is_empty());
    assert!(s["history"].as_array().unwrap().is_empty());
    assert!(s["cooldown"].as_array().unwrap().is_empty());
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let positive = f.snapshot().await;
    assert_eq!(positive["cooldown"].as_array().unwrap().len(), 1);
    assert_eq!(positive["history"].as_array().unwrap().len(), 1);
    assert_eq!(positive["outbox"].as_array().unwrap().len(), 1);
    assert_eq!(positive["guard"].as_array().unwrap().len(), 1);
}
#[sqlx::test]
async fn actual_count_eviction_deletes_matching_history_jobs_but_preserves_guards(pool: PgPool) {
    let f = Fixture::new(pool).await;
    for _ in 0..2 {
        f.ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now(),
        )]))
        .await
        .unwrap();
    }
    let mut tx = f.pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, f.hid).await.unwrap();
    let bound = super::dns_events_db::count_bound(&mut tx, f.hid, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        super::dns_events_db::evict_batch(&mut tx, f.hid, bound, 100)
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    let s = f.snapshot().await;
    assert_eq!(s["dns"].as_array().unwrap().len(), 1);
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
    assert_eq!(s["outbox"].as_array().unwrap().len(), 1);
    assert_eq!(s["guard"].as_array().unwrap().len(), 2);
}
#[sqlx::test]
async fn proxy_privacy_shortening_cannot_be_extended_and_expiry_erases_jobs(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ingest_proxy(f.proxy_batch(vec![
        f.proxy_event(Uuid::new_v4(), Utc::now() - Duration::seconds(5)),
    ]))
    .await
    .unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, f.hid).await.unwrap();
    super::network_alert_retention::shorten_proxy(&mut tx, f.hid, Utc::now(), 60)
        .await
        .unwrap();
    let short: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM network_proxy_events WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    super::network_alert_retention::shorten_proxy(&mut tx, f.hid, Utc::now(), 604800)
        .await
        .unwrap();
    let same: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM network_proxy_events WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(short, same);
    super::proxy_events_db::prune(&mut tx, f.hid, Utc::now(), 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let s = f.snapshot().await;
    assert!(s["proxy"].as_array().unwrap().is_empty());
    assert!(s["history"].as_array().unwrap().is_empty());
    assert!(s["outbox"].as_array().unwrap().is_empty());
    assert_eq!(s["guard"].as_array().unwrap().len(), 1);
}
#[sqlx::test]
async fn gateway_soft_revoke_cancels_unsent_jobs_preserving_exact_history_and_source(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let before = f.snapshot().await;
    assert!(
        super::gateway_service::revoke_gateway(&f.pool, f.hid, f.dns)
            .await
            .unwrap()
    );
    let after = f.snapshot().await;
    assert_eq!(after["dns"], before["dns"]);
    assert_eq!(after["history"], before["history"]);
    assert_eq!(after["outbox"][0]["state"], "cancelled");
    assert_eq!(after["outbox"][0]["last_error_code"], "revoked");
    super::gateway_service::revoke_gateway(&f.pool, f.hid, f.dns)
        .await
        .unwrap();
    assert_eq!(f.snapshot().await["outbox"], after["outbox"]);
}
#[sqlx::test]
async fn dns_gateway_fk_cascade_erases_history_jobs_but_not_minimal_guard(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    sqlx::query("DELETE FROM network_gateways WHERE household_id=$1 AND id=$2")
        .bind(f.hid)
        .bind(f.dns)
        .execute(&f.pool)
        .await
        .unwrap();
    let s = f.snapshot().await;
    assert!(s["dns"].as_array().unwrap().is_empty());
    assert!(s["history"].as_array().unwrap().is_empty());
    assert!(s["outbox"].as_array().unwrap().is_empty());
    assert_eq!(s["guard"].as_array().unwrap().len(), 1);
}
#[sqlx::test]
async fn earned_cooldown_scope_survives_later_source_erasure_without_content(pool: PgPool) {
    let f = Fixture::new(pool).await;
    sqlx::query("UPDATE network_alert_rules SET body=jsonb_set(body,'{cooldown_secs}','300') WHERE household_id=$1 AND id=$2").bind(f.hid).bind(f.rule).execute(&f.pool).await.unwrap();
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let before = f.snapshot().await;
    assert_eq!(before["cooldown"].as_array().unwrap().len(), 1);
    sqlx::query("DELETE FROM network_dns_events WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    let after = f.snapshot().await;
    assert_eq!(after["cooldown"], before["cooldown"]);
    assert!(after["history"].as_array().unwrap().is_empty());
}
#[sqlx::test]
async fn legacy_dns_cutover_keeps_unknown_digest_and_never_backfills_alerts(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let eid = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query("INSERT INTO network_dns_events(household_id,gateway_id,event_id,observed_at,name,query_type,protocol,allow,reason_code,cache_state) VALUES($1,$2,$3,$4,'example.test','A','udp',false,'household_default_deny','unknown')").bind(f.hid).bind(f.dns).bind(eid).bind(now).execute(&f.pool).await.unwrap();
    f.ingest_dns(f.dns_batch(vec![f.dns_event(eid, "other.example.test", now)]))
        .await
        .unwrap();
    let s = f.snapshot().await;
    assert_eq!(s["guard"][0]["digest_kind"], "legacy_dns_unknown");
    assert!(s["guard"][0]["payload_sha256"].is_null());
    assert!(s["history"].as_array().unwrap().is_empty());
}
#[sqlx::test(migrations = false)]
async fn forward_0095_seeds_only_retained_legacy_identity_and_keeps_0094_history(pool: PgPool) {
    let all = sqlx::migrate!("./migrations");
    let before = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter().filter(|m| m.version < 95).cloned().collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    before.run(&pool).await.unwrap();
    let f = Fixture::legacy_0094(pool.clone()).await;
    let eid = Uuid::new_v4();
    let historical = Uuid::new_v4();
    let stamp = Utc::now();
    for event in [eid, historical] {
        sqlx::query("INSERT INTO network_dns_events(household_id,gateway_id,event_id,observed_at,name,query_type,protocol,allow,reason_code,cache_state) VALUES($1,$2,$3,$4,'example.test','A','udp',false,'household_default_deny','unknown')").bind(f.hid).bind(f.dns).bind(event).bind(stamp).execute(&pool).await.unwrap();
    }
    // Explicit owned 0094 storage fixture, not a preexisting public ingest hook.
    sqlx::query("INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until) VALUES($1,'dns','00000000-0000-0000-0000-000000000000',$2,$3,$4,$5)").bind(f.hid).bind(historical).bind("a".repeat(64)).bind(stamp).bind(stamp+Duration::days(30)+Duration::seconds(60)).execute(&pool).await.unwrap();
    let history = Uuid::new_v4();
    let payload = json!({"version":2,"family":"network","owned_0094_fixture":true,"source_key":{"source":"dns","household_id":f.hid,"event_id":historical},"observation":{"kind":"dns","host":"example.test"},"category":{"state":"unknown"},"match_snapshot":{"version":1,"condition":{"kind":"domain","host":"example.test","mode":"suffix"},"outcome":{"kind":"matched","field":"host"}}});
    sqlx::query("INSERT INTO network_alert_history(household_id,id,rule_id,rule_revision,source,source_gateway,event_id,gateway_id,observed_at,received_at,matched_at,expires_at,payload) VALUES($1,$2,$3,1,'dns','00000000-0000-0000-0000-000000000000',$4,$5,$6,$6,$6,$7,$8)").bind(f.hid).bind(history).bind(f.rule).bind(historical).bind(f.dns).bind(stamp).bind(stamp+Duration::hours(1)).bind(payload).execute(&pool).await.unwrap();
    let binding: Uuid =
        sqlx::query_scalar("SELECT id FROM network_alert_bindings WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO network_alert_outbox(household_id,id,history_id,binding_id,state,available_at,expires_at) VALUES($1,$2,$3,$4,'pending',$5,$6)").bind(f.hid).bind(Uuid::new_v4()).bind(history).bind(binding).bind(stamp).bind(stamp+Duration::hours(1)).execute(&pool).await.unwrap();
    // Nonempty source/receipt/usage projections make the forward-migration
    // equality checks exercise actual legacy rows, not empty arrays.
    sqlx::query("INSERT INTO network_proxy_events(household_id,gateway_id,event_id,device_id,worker_instance_id,observed_at,received_at,expires_at,payload,payload_sha256) VALUES($1,$2,$3,$4,$5,$6,$6,$7,$8,$9)").bind(f.hid).bind(f.proxy).bind(Uuid::new_v4()).bind(f.device).bind(f.instance).bind(stamp).bind(stamp+Duration::hours(1)).bind(json!({"owned_legacy_source":true})).bind("b".repeat(64)).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO network_dns_event_batches(household_id,gateway_id,batch_id,body_sha256,event_count,inserted_count,received_at) VALUES($1,$2,$3,$4,1,1,$5)").bind(f.hid).bind(f.dns).bind(Uuid::new_v4()).bind("c".repeat(64)).bind(stamp).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO network_proxy_event_batches(household_id,gateway_id,batch_id,body_sha256,event_count,inserted_count,received_at,expires_at) VALUES($1,$2,$3,$4,1,1,$5,$6)").bind(f.hid).bind(f.proxy).bind(Uuid::new_v4()).bind("d".repeat(64)).bind(stamp).bind(stamp+Duration::hours(1)).execute(&pool).await.unwrap();
    sqlx::query("UPDATE network_gateway_credentials SET last_used_at=$2 WHERE household_id=$1")
        .bind(f.hid)
        .bind(stamp - Duration::seconds(10))
        .execute(&pool)
        .await
        .unwrap();
    let old = f.snapshot().await;
    assert_eq!(old["history"].as_array().unwrap().len(), 1);
    assert_eq!(old["outbox"].as_array().unwrap().len(), 1);
    let through_0095 = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter().filter(|m| m.version <= 95).cloned().collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    through_0095.run(&pool).await.unwrap();
    let kind: String = sqlx::query_scalar(
        "SELECT digest_kind FROM network_alert_admissions WHERE household_id=$1 AND event_id=$2",
    )
    .bind(f.hid)
    .bind(eid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "legacy_dns_unknown");
    let preserved = f.snapshot().await;
    assert_eq!(preserved["history"], old["history"]);
    assert_eq!(preserved["outbox"], old["outbox"]);
    for key in [
        "dns",
        "proxy",
        "dns_receipt",
        "proxy_receipt",
        "usage",
        "cooldown",
        "evaluations",
    ] {
        assert_eq!(preserved[key], old[key], "forward migration changed {key}");
    }
    // Later migrations may add columns (for example targets_sealed). Compare
    // replay against the fully upgraded representation, while the preservation
    // assertions above isolate exactly the 0094 -> 0095 migration.
    all.run(&pool).await.unwrap();
    let current = f.snapshot().await;
    let mut expected_current = preserved.clone();
    // Later DNS telemetry starts unknown for retained rows; it must not infer
    // response facts or a client address for legacy events.
    for event in expected_current["dns"].as_array_mut().unwrap() {
        for key in [
            "client_addr",
            "response_error",
            "response_outcome",
            "response_rcode",
        ] {
            event
                .as_object_mut()
                .unwrap()
                .insert(key.into(), json!(null));
        }
    }
    for job in expected_current["outbox"].as_array_mut().unwrap() {
        job.as_object_mut()
            .unwrap()
            .insert("targets_sealed".into(), json!(false));
    }
    assert_eq!(
        current, expected_current,
        "later migrations changed retained legacy data"
    );
    f.ingest_dns(f.dns_batch(vec![f.dns_event(eid, "example.test", stamp)]))
        .await
        .unwrap();
    let after = f.snapshot().await;
    assert_eq!(current["history"], after["history"]);
    assert_eq!(current["outbox"], after["outbox"]);
    assert_eq!(current["guard"], after["guard"]);
    for key in ["dns", "proxy", "proxy_receipt", "cooldown", "evaluations"] {
        assert_eq!(after[key], current[key], "legacy replay changed {key}");
    }
    assert_eq!(
        after["dns_receipt"].as_array().unwrap().len(),
        current["dns_receipt"].as_array().unwrap().len() + 1
    );
    assert_ne!(after["usage"], current["usage"]);
}

#[sqlx::test]
async fn source_delete_failure_rolls_back_history_and_jobs_and_guard_exactly(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ingest_proxy(f.proxy_batch(vec![f.proxy_event(Uuid::new_v4(), Utc::now())]))
        .await
        .unwrap();
    let before = f.snapshot().await;
    sqlx::raw_sql("CREATE FUNCTION owned_after_source_delete_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned source delete rollback'; END; $$; CREATE TRIGGER owned_after_source_delete_failure AFTER DELETE ON network_proxy_events FOR EACH ROW EXECUTE FUNCTION owned_after_source_delete_failure();").execute(&f.pool).await.unwrap();
    assert!(
        sqlx::query("DELETE FROM network_proxy_events WHERE household_id=$1")
            .bind(f.hid)
            .execute(&f.pool)
            .await
            .is_err()
    );
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn local_catalog_generation_and_known_blocked_category_use_actual_rows(pool: PgPool) {
    let f = Fixture::new(pool).await;
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&f.pool)
        .await
        .unwrap();
    let cat: i64 = sqlx::query_scalar(
        "INSERT INTO url_categories(key,enabled) VALUES('owned_category',true) RETURNING id",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO url_category_overrides_domain(category_id,domain) VALUES($1,'example.test')",
    )
    .bind(cat)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE network_alert_rules SET body=jsonb_set(body,'{condition}',$3) WHERE household_id=$1 AND id=$2").bind(f.hid).bind(f.rule).bind(json!({"kind":"blocked_category","category_key":"owned_category"})).execute(&f.pool).await.unwrap();
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let s = f.snapshot().await;
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
    assert_eq!(
        s["history"][0]["payload"]["category"]["provenance"]["basis"],
        "domain"
    );
    assert_eq!(s["history"][0]["payload"]["decision"], "blocked");
    let mut allowed = f.dns_event(Uuid::new_v4(), "example.test", Utc::now());
    allowed["allow"] = json!(true);
    f.ingest_dns(f.dns_batch(vec![allowed])).await.unwrap();
    assert_eq!(f.snapshot().await["history"], s["history"]);
}
#[sqlx::test]
async fn catalog_all_semantic_tables_are_generation_triggered_and_snapshot_is_deterministic(
    pool: PgPool,
) {
    let tables:Vec<String>=sqlx::query_scalar("SELECT c.relname::text FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid WHERE t.tgfoid='network_alert_catalog_changed'::regproc ORDER BY c.relname").fetch_all(&pool).await.unwrap();
    assert_eq!(tables.len(), 7);
    let before: i64 =
        sqlx::query_scalar("SELECT revision FROM network_alert_catalog_generation WHERE id=1")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    let after: i64 =
        sqlx::query_scalar("SELECT revision FROM network_alert_catalog_generation WHERE id=1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(after > before);
    for key in ["z_owned", "a_owned"] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO url_categories(key,enabled) VALUES($1,true) RETURNING id",
        )
        .bind(key)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO url_category_domain_entries(category_id,domain) VALUES($1,'example.test')",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO url_categorization_release(version,sha256,active) VALUES('owned',$1,true)",
    )
    .bind("b".repeat(64))
    .execute(&pool)
    .await
    .unwrap();
    let mut c = pool.acquire().await.unwrap();
    let evidence = super::network_alert_catalog::classify(&mut c, "sub.example.test", None)
        .await
        .unwrap();
    let value = serde_json::to_value(evidence).unwrap();
    assert_eq!(value["provenance"]["key"], "a_owned");
}
#[sqlx::test]
async fn bounded_idle_cursor_advances_without_extending_or_exposing_source_content(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let n = super::network_alert_retention::sweep(
        &f.pool,
        "dns_events",
        Utc::now() + Duration::seconds(1),
        1,
        1,
    )
    .await
    .unwrap();
    assert_eq!(n, 1);
    let cursor: Uuid = sqlx::query_scalar(
        "SELECT last_household FROM network_alert_retention_cursor WHERE kind='dns_events'",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(cursor, f.hid);
    let s = f.snapshot().await;
    assert!(s["history"].as_array().unwrap().is_empty());
    assert_eq!(s["guard"].as_array().unwrap().len(), 1);
}
#[test]
fn projection_preserves_exact_available_path_and_suppresses_unavailable_shapes() {
    use super::network_alert_dto::{RetainedObservation, RetainedPath};
    assert!(
        super::network_alert_observation::dns("_service.example.test").is_some_and(
            |p| matches!(p,RetainedObservation::Dns {host} if host=="_service.example.test")
        )
    );
    assert!(super::network_alert_observation::proxy("https://[::1]","/owned","inspected_https").is_some_and(|p|matches!(p,RetainedObservation::Http {host,origin,path:RetainedPath::Available(path),..} if host=="[::1]" && origin=="https://[::1]" && path=="/owned")));
    assert!(super::network_alert_observation::proxy(
        "https://example.test",
        "/oauth/token",
        "inspected_https"
    )
    .is_some_and(|p| matches!(
        p,
        RetainedObservation::Http {
            path: RetainedPath::Unavailable,
            ..
        }
    )));
}

#[sqlx::test]
async fn maintained_policy_insert_shortens_source_history_and_jobs_in_same_transaction(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    f.ingest_proxy(f.proxy_batch(vec![
        f.proxy_event(Uuid::new_v4(), Utc::now() - Duration::seconds(5)),
    ]))
    .await
    .unwrap();
    let before = f.snapshot().await;
    let mut tx = f.pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, f.hid).await.unwrap();
    super::policy_db::insert_policy(
        &mut tx,
        f.hid,
        1,
        1,
        br#"{"event_retention_secs":1}"#,
        &"a".repeat(64),
        "publish",
        None,
        Utc::now(),
        f.admin,
    )
    .await
    .unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_alert_history WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(count, 0);
    tx.rollback().await.unwrap();
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn catalog_semantic_generation_rolls_back_with_writer_and_disabled_catalog_is_unknown(
    pool: PgPool,
) {
    let before: i64 =
        sqlx::query_scalar("SELECT revision FROM network_alert_catalog_generation WHERE id=1")
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&mut *tx)
        .await
        .unwrap();
    let changed: i64 =
        sqlx::query_scalar("SELECT revision FROM network_alert_catalog_generation WHERE id=1")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(changed > before);
    tx.rollback().await.unwrap();
    let after: i64 =
        sqlx::query_scalar("SELECT revision FROM network_alert_catalog_generation WHERE id=1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after, before);
    let mut c = pool.acquire().await.unwrap();
    let value = serde_json::to_value(
        super::network_alert_catalog::classify(
            &mut c,
            "example.test",
            Some("https://example.test/owned"),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(value["state"], "unknown");
}
#[sqlx::test]
async fn category_url_prefix_is_literal_segment_bounded_and_never_available_to_dns(pool: PgPool) {
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO url_categories(key,enabled) VALUES('owned_path_category',true) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO url_category_overrides_url(category_id,url_prefix) VALUES($1,'https://example.test/owned')").bind(id).execute(&pool).await.unwrap();
    let mut c = pool.acquire().await.unwrap();
    let hit = serde_json::to_value(
        super::network_alert_catalog::classify(
            &mut c,
            "example.test",
            Some("https://example.test/owned/child"),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(hit["state"], "known");
    assert_eq!(hit["provenance"]["basis"], "safe_url_prefix");
    let miss = serde_json::to_value(
        super::network_alert_catalog::classify(
            &mut c,
            "example.test",
            Some("https://example.test/owned-other"),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(miss["state"], "unknown");
    let dns = serde_json::to_value(
        super::network_alert_catalog::classify(&mut c, "example.test", None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dns["state"], "unknown");
}

#[sqlx::test]
async fn catalog_density_budget_is_unknown_instead_of_partial_known_selection(pool: PgPool) {
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO url_categories(key,enabled) SELECT 'owned_dense_'||g::text,true FROM generate_series(1,65) g").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO url_category_domain_entries(category_id,domain) SELECT id,'example.test' FROM url_categories WHERE key LIKE 'owned_dense_%'").execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO url_categorization_release(version,sha256,active) VALUES('owned',$1,true)",
    )
    .bind("a".repeat(64))
    .execute(&pool)
    .await
    .unwrap();
    let mut c = pool.acquire().await.unwrap();
    let value = serde_json::to_value(
        super::network_alert_catalog::classify(&mut c, "example.test", None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value["state"], "unknown");
}
#[sqlx::test]
async fn source_delete_erasure_is_household_isolated(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let foreign = Fixture::new(pool).await;
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    foreign
        .ingest_dns(foreign.dns_batch(vec![foreign.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now(),
        )]))
        .await
        .unwrap();
    let before = foreign.snapshot().await;
    sqlx::query("DELETE FROM network_dns_events WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(foreign.snapshot().await, before);
    assert!(f.snapshot().await["history"].as_array().unwrap().is_empty());
}
#[sqlx::test]
async fn dns_privacy_deadline_shortening_never_extends_prior_history(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, f.hid).await.unwrap();
    super::network_alert_retention::shorten_dns(&mut tx, f.hid, Utc::now(), 1)
        .await
        .unwrap();
    let short: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM network_alert_history WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    super::network_alert_retention::shorten_dns(&mut tx, f.hid, Utc::now(), 30)
        .await
        .unwrap();
    let same: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM network_alert_history WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(short, same);
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn origin_only_catalog_override_matches_exact_origin_and_observable_paths(pool: PgPool) {
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    let category: i64 = sqlx::query_scalar(
        "INSERT INTO url_categories(key,enabled) VALUES('owned_origin_category',true) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO url_category_overrides_url(category_id,url_prefix) VALUES($1,'https://example.test')").bind(category).execute(&pool).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for path in ["/", "/owned/child", "/other"] {
        let url = format!("https://example.test{path}");
        let value = serde_json::to_value(
            super::network_alert_catalog::classify(&mut conn, "example.test", Some(&url))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value["state"], "known");
        assert_eq!(value["provenance"]["key"], "owned_origin_category");
        assert_eq!(value["provenance"]["basis"], "safe_url_prefix");
    }
    for (host, url) in [
        ("foreign.test", "https://foreign.test/owned"),
        ("example.test.evil", "https://example.test.evil/owned"),
        ("example.test", "http://example.test/owned"),
    ] {
        let value = serde_json::to_value(
            super::network_alert_catalog::classify(&mut conn, host, Some(url))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value["state"], "unknown");
    }
    assert_eq!(
        serde_json::to_value(
            super::network_alert_catalog::classify(&mut conn, "example.test", None)
                .await
                .unwrap()
        )
        .unwrap()["state"],
        "unknown"
    );
}

async fn catalog_snapshot(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar(r"SELECT jsonb_build_object(
      'generation',(SELECT to_jsonb(g) FROM network_alert_catalog_generation g WHERE id=1),
      'release',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e::text),'[]') FROM url_categorization_release e),
      'categories',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e::text),'[]') FROM url_categories e),
      'domains',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e::text),'[]') FROM url_category_domain_entries e),
      'urls',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e::text),'[]') FROM url_category_url_entries e),
      'domain_overrides',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e::text),'[]') FROM url_category_overrides_domain e),
      'url_overrides',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e::text),'[]') FROM url_category_overrides_url e),
      'settings',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY e::text),'[]') FROM url_categorization_settings e))")
        .fetch_one(pool).await.unwrap()
}

#[sqlx::test]
async fn all_seven_catalog_truncates_reject_and_restore_data_and_generation(pool: PgPool) {
    let category:i64=sqlx::query_scalar("INSERT INTO url_categories(key,enabled) VALUES('owned_truncate_category',true) RETURNING id").fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO url_categorization_release(version,sha256,active) VALUES('owned',$1,true)",
    )
    .bind("c".repeat(64))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO url_category_domain_entries(category_id,domain) VALUES($1,'example.test')",
    )
    .bind(category)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO url_category_url_entries(category_id,url_prefix) VALUES($1,'https://example.test/owned')").bind(category).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO url_category_overrides_domain(category_id,domain) VALUES($1,'example.test')",
    )
    .bind(category)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO url_category_overrides_url(category_id,url_prefix) VALUES($1,'https://example.test')").bind(category).execute(&pool).await.unwrap();
    let tables:Vec<String>=sqlx::query_scalar("SELECT c.relname::text FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid WHERE t.tgfoid='network_alert_catalog_no_truncate'::regproc AND t.tgtype=34 ORDER BY c.relname").fetch_all(&pool).await.unwrap();
    assert_eq!(tables.len(), 7);
    let before = catalog_snapshot(&pool).await;
    // Literal owned-fixture statements, no concurrent lock/deadlock procedure.
    for statement in [
        "TRUNCATE url_categorization_release CASCADE",
        "TRUNCATE url_category_domain_entries CASCADE",
        "TRUNCATE url_category_url_entries CASCADE",
        "TRUNCATE url_category_overrides_domain CASCADE",
        "TRUNCATE url_category_overrides_url CASCADE",
        "TRUNCATE url_categories CASCADE",
        "TRUNCATE url_categorization_settings CASCADE",
    ] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE url_categorization_settings SET enabled=NOT enabled WHERE id=1")
            .execute(&mut *tx)
            .await
            .unwrap();
        let revision: i64 =
            sqlx::query_scalar("SELECT revision FROM network_alert_catalog_generation WHERE id=1")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert!(revision > before["generation"]["revision"].as_i64().unwrap());
        let error = sqlx::query(statement).execute(&mut *tx).await.unwrap_err();
        let db = error.as_database_error().unwrap();
        assert_eq!(db.code().as_deref(), Some("P0001"));
        assert_eq!(
            db.message(),
            "network catalog changes require scoped writes"
        );
        tx.rollback().await.unwrap();
        assert_eq!(catalog_snapshot(&pool).await, before);
    }
}

// Owned structural maintenance fixture: each history has its own retained DNS
// source/guard and one job. It makes no claim that bulk rows were HTTP matched.
async fn seed_expired_history(f: &Fixture, count: i32) {
    sqlx::query(r#"WITH source AS (
      INSERT INTO network_dns_events(household_id,gateway_id,event_id,observed_at,name,query_type,protocol,allow,reason_code,cache_state)
      SELECT $1,$2,md5($1::text||':'||g::text)::uuid,CURRENT_TIMESTAMP-interval '2 hours','example.test','A','udp',false,'household_default_deny','unknown' FROM generate_series(1,$3::integer) g RETURNING event_id,observed_at
    ), guards AS (
      INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind)
      SELECT $1,'dns','00000000-0000-0000-0000-000000000000',event_id,repeat('a',64),observed_at,observed_at+interval '2592060 seconds','dns_typed_v1' FROM source RETURNING event_id
    ), history AS (
      INSERT INTO network_alert_history(household_id,id,rule_id,rule_revision,source,source_gateway,event_id,gateway_id,observed_at,received_at,matched_at,expires_at,payload)
      SELECT $1,s.event_id,$4,1,'dns','00000000-0000-0000-0000-000000000000',s.event_id,$2,s.observed_at,s.observed_at,s.observed_at,CURRENT_TIMESTAMP-interval '1 second','{"owned_retention_fixture":true}'::jsonb FROM source s JOIN guards g USING(event_id) RETURNING id,expires_at
    ) INSERT INTO network_alert_outbox(household_id,id,history_id,binding_id,state,available_at,expires_at)
      SELECT $1,h.id,h.id,b.id,'pending',CURRENT_TIMESTAMP,h.expires_at FROM history h CROSS JOIN network_alert_bindings b WHERE b.household_id=$1"#)
        .bind(f.hid).bind(f.dns).bind(count).bind(f.rule).execute(&f.pool).await.unwrap();
}
async fn history_job_counts(f: &Fixture) -> (i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM network_alert_history WHERE household_id=$1),(SELECT count(*) FROM network_alert_outbox WHERE household_id=$1)").bind(f.hid).fetch_one(&f.pool).await.unwrap()
}

#[sqlx::test]
async fn idle_history_selection_is_1024_and_multi_household_cursor_makes_progress(pool: PgPool) {
    let heavy = Fixture::new(pool.clone()).await;
    let other = Fixture::new(pool.clone()).await;
    seed_expired_history(&heavy, 1100).await;
    seed_expired_history(&other, 1).await;
    assert_eq!(history_job_counts(&heavy).await, (1100, 1100));
    assert_eq!(history_job_counts(&other).await, (1, 1));
    let before = heavy.snapshot().await;
    let foreign_before = other.snapshot().await;
    let cutoff = Utc::now() - Duration::days(7);
    assert_eq!(
        super::network_alert_retention::sweep(&pool, "dns_events", cutoff, 5000, 1000)
            .await
            .unwrap(),
        0
    );
    assert_eq!(history_job_counts(&heavy).await, (76, 76));
    assert_eq!(history_job_counts(&other).await, (0, 0));
    let cursor: Uuid = sqlx::query_scalar(
        "SELECT last_household FROM network_alert_retention_cursor WHERE kind='dns_events'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cursor, heavy.hid.max(other.hid));
    for (f, old) in [(&heavy, &before), (&other, &foreign_before)] {
        let after = f.snapshot().await;
        for key in [
            "dns",
            "proxy",
            "guard",
            "cooldown",
            "evaluations",
            "dns_receipt",
            "proxy_receipt",
            "usage",
        ] {
            assert_eq!(
                after[key], old[key],
                "background history cleanup changed {key}"
            );
        }
    }
    assert_eq!(
        super::network_alert_retention::sweep(&pool, "dns_events", cutoff, 5000, 1000)
            .await
            .unwrap(),
        0
    );
    assert_eq!(history_job_counts(&heavy).await, (0, 0));
    assert_eq!(history_job_counts(&other).await, (0, 0));
}

#[sqlx::test]
async fn idle_proxy_shortening_caps_history_and_jobs_while_source_progress_is_bounded(
    pool: PgPool,
) {
    let f = Fixture::new(pool.clone()).await;
    // Owned legacy storage fixture with deadlines longer than current default
    // privacy policy. Foreground writers do not create these overdue deadlines.
    sqlx::query(r#"WITH source AS (
      INSERT INTO network_proxy_events(household_id,gateway_id,event_id,device_id,worker_instance_id,observed_at,received_at,expires_at,payload,payload_sha256)
      SELECT $1,$2,md5($1::text||':'||g::text)::uuid,$3,$4,CURRENT_TIMESTAMP-interval '5 minutes',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP+interval '10 days','{"owned_retention_fixture":true}'::jsonb,repeat('b',64) FROM generate_series(1,1100) g RETURNING event_id,observed_at,expires_at
    ), guards AS (
      INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind)
      SELECT $1,'proxy',$2,event_id,repeat('b',64),observed_at,observed_at+interval '2592060 seconds','proxy_instance_v1' FROM source RETURNING event_id
    ), history AS (
      INSERT INTO network_alert_history(household_id,id,rule_id,rule_revision,source,source_gateway,event_id,gateway_id,device_id,observed_at,received_at,matched_at,expires_at,payload)
      SELECT $1,s.event_id,$5,1,'proxy',$2,s.event_id,$2,$3,s.observed_at,s.observed_at,s.observed_at,s.expires_at,'{"owned_retention_fixture":true}'::jsonb FROM source s JOIN guards g USING(event_id) RETURNING id,expires_at
    ) INSERT INTO network_alert_outbox(household_id,id,history_id,binding_id,state,available_at,expires_at)
      SELECT $1,h.id,h.id,b.id,'pending',CURRENT_TIMESTAMP,h.expires_at FROM history h CROSS JOIN network_alert_bindings b WHERE b.household_id=$1"#)
        .bind(f.hid).bind(f.proxy).bind(f.device).bind(f.instance).bind(f.rule).execute(&pool).await.unwrap();
    let before = f.snapshot().await;
    assert_eq!(
        super::network_alert_retention::sweep(&pool, "proxy", Utc::now(), 5000, 1000)
            .await
            .unwrap(),
        0
    );
    let (source_long,history_long,job_long):(i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM network_proxy_events WHERE household_id=$1 AND expires_at>observed_at+interval '7 days'),(SELECT count(*) FROM network_alert_history WHERE household_id=$1 AND expires_at>observed_at+interval '7 days'),(SELECT count(*) FROM network_alert_outbox o JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id WHERE o.household_id=$1 AND o.expires_at>h.observed_at+interval '7 days')")
        .bind(f.hid).fetch_one(&pool).await.unwrap();
    assert_eq!((source_long, history_long, job_long), (0, 76, 76));
    assert_eq!(history_job_counts(&f).await, (1100, 1100));
    assert_eq!(
        super::network_alert_retention::sweep(&pool, "proxy", Utc::now(), 5000, 1000)
            .await
            .unwrap(),
        0
    );
    let after = f.snapshot().await;
    for key in [
        "guard",
        "cooldown",
        "evaluations",
        "dns_receipt",
        "proxy_receipt",
        "usage",
    ] {
        assert_eq!(after[key], before[key]);
    }
    for history in after["history"].as_array().unwrap() {
        let id = &history["id"];
        let source = after["proxy"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| &e["event_id"] == id)
            .unwrap();
        assert_eq!(history["expires_at"], source["expires_at"]);
        let job = after["outbox"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| &j["history_id"] == id)
            .unwrap();
        assert_eq!(job["expires_at"], history["expires_at"]);
    }
}

#[sqlx::test]
async fn background_proxy_source_delete_and_update_share_budget_and_make_progress(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    sqlx::query("INSERT INTO network_proxy_events(household_id,gateway_id,event_id,device_id,worker_instance_id,observed_at,received_at,expires_at,payload,payload_sha256) SELECT $1,$2,md5($1::text||':'||g::text)::uuid,$3,$4,CURRENT_TIMESTAMP-make_interval(secs=>CASE WHEN g=1 THEN 7200 ELSE 300 END),CURRENT_TIMESTAMP,CURRENT_TIMESTAMP+interval '7 days','{}'::jsonb,repeat('c',64) FROM generate_series(1,5) g")
        .bind(f.hid).bind(f.proxy).bind(f.device).bind(f.instance).execute(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, f.hid).await.unwrap();
    let first = super::proxy_events_db::prune_background(&mut tx, f.hid, Utc::now(), 3600, 2, 1)
        .await
        .unwrap();
    assert_eq!(first, (1, 0, 1));
    let remaining:i64=sqlx::query_scalar("SELECT count(*) FROM network_proxy_events WHERE household_id=$1 AND expires_at>observed_at+interval '1 hour'").bind(f.hid).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(remaining, 3);
    assert_eq!(
        super::proxy_events_db::prune_background(&mut tx, f.hid, Utc::now(), 3600, 2, 1)
            .await
            .unwrap(),
        (0, 0, 2)
    );
    assert_eq!(
        super::proxy_events_db::prune_background(&mut tx, f.hid, Utc::now(), 3600, 2, 1)
            .await
            .unwrap(),
        (0, 0, 1)
    );
    tx.commit().await.unwrap();
    assert_eq!(f.snapshot().await["proxy"].as_array().unwrap().len(), 4);
}

#[sqlx::test]
async fn source_delete_cascade_has_separate_household_fanout_budget(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    seed_expired_history(&f, 1100).await;
    let before = f.snapshot().await;
    // Source DELETE retirement is separately allowed to cascade beyond the
    // direct 1024 history selection, within existing 5000/4096 household caps.
    assert_eq!(
        super::network_alert_retention::sweep(
            &pool,
            "dns_events",
            Utc::now() + Duration::seconds(1),
            5000,
            1000
        )
        .await
        .unwrap(),
        1100
    );
    let after = f.snapshot().await;
    assert!(after["dns"].as_array().unwrap().is_empty());
    assert_eq!(history_job_counts(&f).await, (0, 0));
    for key in [
        "guard",
        "cooldown",
        "evaluations",
        "dns_receipt",
        "proxy_receipt",
        "usage",
    ] {
        assert_eq!(after[key], before[key]);
    }
}

#[sqlx::test]
async fn background_over_cap_cascade_fails_closed_with_exact_outer_rollback(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    // Deliberately invalid legacy state is left byte-exact. It must not prevent
    // a healthy household later in cursor order from receiving maintenance.
    seed_expired_history(&f, 4097).await;
    let healthy = Fixture::new(pool.clone()).await;
    seed_expired_history(&healthy, 2).await;
    // Start immediately before f in the circular order, regardless of random IDs.
    let predecessor = if healthy.hid < f.hid {
        healthy.hid
    } else {
        Uuid::nil()
    };
    sqlx::query(
        "UPDATE network_alert_retention_cursor SET last_household=$1 WHERE kind='dns_events'",
    )
    .bind(predecessor)
    .execute(&pool)
    .await
    .unwrap();
    let before = f.snapshot().await;
    assert_eq!(
        super::network_alert_retention::sweep(
            &pool,
            "dns_events",
            Utc::now() + Duration::seconds(1),
            5000,
            1000
        )
        .await
        .unwrap(),
        2
    );
    assert_eq!(f.snapshot().await, before);
    assert_eq!(history_job_counts(&healthy).await, (0, 0));
    assert!(healthy.snapshot().await["dns"]
        .as_array()
        .unwrap()
        .is_empty());
    let cursor: Uuid = sqlx::query_scalar(
        "SELECT last_household FROM network_alert_retention_cursor WHERE kind='dns_events'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cursor, healthy.hid);
    // A later tick must pass the same unrepaired over-cap household again.
    let later = Fixture::new(pool.clone()).await;
    seed_expired_history(&later, 1).await;
    assert_eq!(
        super::network_alert_retention::sweep(
            &pool,
            "dns_events",
            Utc::now() + Duration::seconds(1),
            5000,
            1000
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(f.snapshot().await, before);
    assert_eq!(history_job_counts(&later).await, (0, 0));
    assert!(later.snapshot().await["dns"].as_array().unwrap().is_empty());
}

#[sqlx::test]
async fn catalog_page_is_bounded_and_keeps_each_hosts_candidates_isolated(pool: PgPool) {
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO url_categories(key,enabled) VALUES('owned_page',true) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO url_category_overrides_domain(category_id,domain) VALUES($1,'classified.test')").bind(id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO url_category_overrides_url(category_id,url_prefix) VALUES($1,'https://path.test/only')").bind(id).execute(&pool).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let input = [
        ("sub.classified.test", None),
        ("unknown.test", None),
        ("path.test", Some("https://path.test/only/child")),
        ("path.test", None),
        ("", None),
    ];
    let rows = super::network_alert_catalog::classify_many(&mut conn, &input)
        .await
        .unwrap();
    assert_eq!(rows.len(), 5);
    for (index, row) in rows.iter().enumerate() {
        let value = serde_json::to_value(row).unwrap();
        assert_eq!(
            value["state"],
            if index == 0 || index == 2 {
                "known"
            } else {
                "unknown"
            }
        );
    }
    let page = vec![("sub.classified.test", None); 200];
    assert_eq!(
        super::network_alert_catalog::classify_many(&mut conn, &page)
            .await
            .unwrap()
            .len(),
        200
    );
    assert!(super::network_alert_catalog::classify_many(
        &mut conn,
        &vec![("classified.test", None); 201]
    )
    .await
    .is_err());
}

/// A home's lookups would pass the guard cap in under three weeks if each were
/// remembered for the 30 days a proxy event is.
#[sqlx::test]
async fn dns_replay_guards_last_a_day_but_never_outlive_alert_history(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let late = Uuid::new_v4();
    let batch = |id, at| f.dns_batch(vec![f.dns_event(id, "example.test", at)]);
    let two_days_ago = Utc::now() - Duration::days(2);
    let old_guard = || {
        sqlx::query("INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind) VALUES($1,'dns','00000000-0000-0000-0000-000000000000',$2,repeat('a',64),$3,$4,'dns_typed_v1')")
            .bind(f.hid).bind(Uuid::new_v4()).bind(two_days_ago).bind(two_days_ago + Duration::days(30) + Duration::seconds(60)).execute(&f.pool)
    };
    old_guard().await.unwrap();
    assert_eq!(
        f.ingest_dns(batch(late, two_days_ago))
            .await
            .unwrap()
            .inserted,
        1
    );
    let s = f.snapshot().await;
    assert_eq!(s["dns"].as_array().unwrap().len(), 1);
    assert!(
        s["guard"].as_array().unwrap().is_empty(),
        "the first ingest prunes the old guard and a late lookup adds none"
    );
    assert!(s["history"].as_array().unwrap().is_empty());
    // Still not stored twice while the row is there.
    assert_eq!(
        f.ingest_dns(batch(late, two_days_ago))
            .await
            .unwrap()
            .inserted,
        0
    );

    // Two guards past their day: the one alert history refers to has to stay.
    f.ingest_dns(batch(Uuid::new_v4(), Utc::now()))
        .await
        .unwrap();
    old_guard().await.unwrap();
    let mut conn = f.pool.acquire().await.unwrap();
    let removed = super::network_alert_db::prune_expired_admissions(
        &mut conn,
        f.hid,
        "dns",
        Utc::now() + Duration::days(3),
    )
    .await
    .unwrap();
    assert_eq!(removed, 1);
    let s = f.snapshot().await;
    assert_eq!(s["guard"].as_array().unwrap().len(), 1);
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
}
