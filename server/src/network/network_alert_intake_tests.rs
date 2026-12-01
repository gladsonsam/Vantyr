//! SOURCE ONLY, UNRUN. Actual maintained source ingest and owned HTTP worker
//! routes; no event worker process, reporting composition or provider sends.
use super::network_alert_dto::*;
use super::network_alert_service as alerts;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub(super) struct Fixture {
    pub pool: PgPool,
    pub hid: Uuid,
    pub admin: Uuid,
    pub device: Uuid,
    pub dns: Uuid,
    pub proxy: Uuid,
    pub dns_bearer: String,
    pub proxy_bearer: String,
    pub instance: Uuid,
    pub rule: Uuid,
}
impl Fixture {
    pub(super) async fn new(pool: PgPool) -> Self {
        Self::seed(pool, false).await
    }
    // Seed the historical schema directly: current alert services require later
    // usage tables and must never be used to manufacture a pre-0095 fixture.
    pub(super) async fn legacy_0094(pool: PgPool) -> Self {
        Self::seed(pool, true).await
    }
    async fn seed(pool: PgPool, legacy_0094: bool) -> Self {
        let admin:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES($1,'owned-no-login','admin') RETURNING id").bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
        let hid:Uuid=sqlx::query_scalar("INSERT INTO network_households(name,created_by) VALUES('owned intake',$1) RETURNING id").bind(admin).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_admin')").bind(hid).bind(admin).execute(&pool).await.unwrap();
        let device:Uuid=sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label) VALUES($1,$2,'owned device') RETURNING id").bind(hid).bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
        let person:Uuid=sqlx::query_scalar("INSERT INTO network_persons(household_id,display_name) VALUES($1,'owned inventory person') RETURNING id").bind(hid).fetch_one(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO network_assignments(household_id,person_id,device_id) VALUES($1,$2,$3)",
        )
        .bind(hid)
        .bind(person)
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
        let dns = super::gateway_service::create_gateway(&pool, admin, hid, "dns", "owned dns")
            .await
            .unwrap();
        let proxy =
            super::gateway_service::create_gateway(&pool, admin, hid, "proxy", "owned proxy")
                .await
                .unwrap();
        let mut bearers = Vec::new();
        for (gateway, command) in [
            (dns, super::gateway_auth::COMMAND_REPORT_DNS_EVENTS),
            (proxy, super::gateway_auth::COMMAND_REPORT_PROXY_EVENTS),
        ] {
            let (id, secret) = super::gateway_service::issue_credential(
                &pool,
                hid,
                gateway,
                admin,
                Utc::now() + Duration::hours(1),
                &[command.to_owned()],
            )
            .await
            .unwrap();
            bearers.push(super::gateway_auth::format_bearer(id, &secret));
        }
        let rule = if legacy_0094 {
            let binding = Uuid::new_v4();
            sqlx::query("INSERT INTO network_alert_bindings(household_id,id,recipient_user_id,kind,provider_id) VALUES($1,$2,$3,'user_push','web_push')")
                .bind(hid).bind(binding).bind(admin).execute(&pool).await.unwrap();
            let rule = Uuid::new_v4();
            let body = json!({"family":"network","name":"owned intake rule","enabled":true,
                "scope":{"kind":"household"},"condition":{"kind":"domain","host":"example.test","mode":"suffix"},
                "cooldown_secs":0,"recipient_binding_ids":[binding]});
            sqlx::query("INSERT INTO network_alert_rules(household_id,id,revision,body,created_at,updated_at) VALUES($1,$2,1,$3,clock_timestamp(),clock_timestamp())")
                .bind(hid).bind(rule).bind(body).execute(&pool).await.unwrap();
            rule
        } else {
            let mut tx = pool.begin().await.unwrap();
            super::db::lock_household(&mut tx, hid).await.unwrap();
            let _: Uuid =
                sqlx::query_scalar("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
                    .bind(admin)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            let ctx = alerts::PrelockedHousehold::after_caller_locks(&mut tx, hid, &[admin])
                .await
                .unwrap();
            let binding = alerts::create_binding(
                &mut tx,
                &ctx,
                admin,
                admin,
                alerts::BindingDestination::UserPush,
            )
            .await
            .unwrap();
            let rule = validate_rule(NetworkRuleWrite {
                family: AlertFamily::Network,
                name: "owned intake rule".into(),
                enabled: true,
                scope: NetworkScope::Household {},
                condition: NetworkCondition::Domain {
                    host: "example.test".into(),
                    mode: DomainMode::Suffix,
                },
                cooldown_secs: 0,
                recipient_binding_ids: vec![binding],
            })
            .unwrap();
            let (rule, _) = alerts::save_rule(&mut tx, &ctx, admin, None, rule, Utc::now())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            rule
        };
        Self {
            pool,
            hid,
            admin,
            device,
            dns,
            proxy,
            dns_bearer: bearers.remove(0),
            proxy_bearer: bearers.remove(0),
            instance: Uuid::new_v4(),
            rule,
        }
    }
    async fn configure_condition(&self, condition: Value) {
        let mut tx = self.pool.begin().await.unwrap();
        super::db::lock_household(&mut tx, self.hid).await.unwrap();
        let _: Uuid = sqlx::query_scalar("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
            .bind(self.admin)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let ctx = alerts::PrelockedHousehold::after_caller_locks(&mut tx, self.hid, &[self.admin])
            .await
            .unwrap();
        let (revision, mut body): (i64, Value) = sqlx::query_as(
            "SELECT revision,body FROM network_alert_rules WHERE household_id=$1 AND id=$2",
        )
        .bind(self.hid)
        .bind(self.rule)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        body["condition"] = condition;
        let rule = validate_rule(serde_json::from_value(body).unwrap()).unwrap();
        alerts::save_rule(
            &mut tx,
            &ctx,
            self.admin,
            Some((self.rule, revision)),
            rule,
            Utc::now(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    pub(super) fn dns_event(&self, id: Uuid, name: &str, at: DateTime<Utc>) -> Value {
        json!({"event_id":id,"observed_at":at,"name":name,"query_type":"A","protocol":"udp","allow":false,"reason_code":"household_default_deny","cache_state":"unknown"})
    }
    pub(super) fn dns_batch(&self, events: Vec<Value>) -> Value {
        json!({"audience":super::gateway_auth::AUDIENCE,"command":super::gateway_auth::COMMAND_REPORT_DNS_EVENTS,"household_id":self.hid,"gateway_id":self.dns,"kind":"dns","batch_id":Uuid::new_v4(),"events":events})
    }
    pub(super) fn proxy_event(&self, id: Uuid, at: DateTime<Utc>) -> Value {
        json!({"event_id":id,"observed_at":at,"device_id":self.device,"identity_assurance":"worker_device","visibility":"inspected_https","method":"GET","origin":"https://example.test","path":"/owned/visit","allowed":false,"reason_code":"household_default_deny","policy_revision":1})
    }
    pub(super) fn proxy_batch(&self, events: Vec<Value>) -> Value {
        json!({"audience":super::gateway_auth::AUDIENCE,"command":super::gateway_auth::COMMAND_REPORT_PROXY_EVENTS,"household_id":self.hid,"gateway_id":self.proxy,"kind":"proxy","batch_id":Uuid::new_v4(),"worker_instance_id":self.instance,"dropped_events":0,"events":events})
    }
    pub(super) async fn ingest_dns(
        &self,
        body: Value,
    ) -> Result<super::dns_events_service::IngestOutcome, crate::error::ApiError> {
        super::dns_events_service::ingest(
            &self.pool,
            Some(&self.dns_bearer),
            serde_json::from_value(body).unwrap(),
            Utc::now(),
        )
        .await
    }
    pub(super) async fn ingest_proxy(
        &self,
        body: Value,
    ) -> Result<super::proxy_events_service::IngestOutcome, crate::error::ApiError> {
        super::proxy_events_service::ingest(
            &self.pool,
            Some(&self.proxy_bearer),
            serde_json::from_value(body).unwrap(),
            Utc::now(),
        )
        .await
    }
    pub(super) async fn snapshot(&self) -> Value {
        sqlx::query_scalar(r"SELECT jsonb_build_object(
         'dns',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY id),'[]') FROM network_dns_events e WHERE household_id=$1),
         'proxy',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY id),'[]') FROM network_proxy_events e WHERE household_id=$1),
         'guard',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY source,source_gateway,event_id),'[]') FROM network_alert_admissions e WHERE household_id=$1),
         'history',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY id),'[]') FROM network_alert_history e WHERE household_id=$1),
         'outbox',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY id),'[]') FROM network_alert_outbox e WHERE household_id=$1),
         'evaluations',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY source,event_id,rule_id),'[]') FROM network_alert_evaluations e WHERE household_id=$1),
         'cooldown',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY rule_id,subject_id),'[]') FROM network_alert_cooldowns e WHERE household_id=$1),
         'dns_receipt',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY batch_id),'[]') FROM network_dns_event_batches e WHERE household_id=$1),
         'proxy_receipt',(SELECT coalesce(jsonb_agg(to_jsonb(e) ORDER BY batch_id),'[]') FROM network_proxy_event_batches e WHERE household_id=$1),
         'usage',(SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'last',last_used_at) ORDER BY id),'[]') FROM network_gateway_credentials WHERE household_id=$1))")
            .bind(self.hid).fetch_one(&self.pool).await.unwrap()
    }
}

struct OwnedHttp {
    base: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for OwnedHttp {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn http(pool: PgPool) -> OwnedHttp {
    let app = super::worker_routes().with_state(crate::test_support::app_state(pool));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    OwnedHttp {
        base: format!("http://{addr}"),
        task,
    }
}

#[sqlx::test]
async fn actual_dns_worker_http_commits_source_guard_history_jobs_and_replay_once(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let owned = http(f.pool.clone()).await;
    let body = f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]);
    let client = reqwest::Client::new();
    for _ in 0..2 {
        let response = client
            .post(format!("{}/worker/network/dns/events", owned.base))
            .header("authorization", f.dns_bearer.as_str())
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
    }
    let s = f.snapshot().await;
    assert_eq!(s["dns"].as_array().unwrap().len(), 1);
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
    assert_eq!(s["outbox"].as_array().unwrap().len(), 1);
    assert!(s["history"][0]["payload"]["device_id"].is_null());
    assert_eq!(s["guard"][0]["digest_kind"], "dns_typed_v1");
}
#[sqlx::test]
async fn actual_proxy_worker_http_commits_persisted_path_not_reported_person_inference(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let owned = http(f.pool.clone()).await;
    let body = f.proxy_batch(vec![f.proxy_event(Uuid::new_v4(), Utc::now())]);
    let response = reqwest::Client::new()
        .post(format!("{}/worker/network/proxy/events", owned.base))
        .header("authorization", f.proxy_bearer.as_str())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let s = f.snapshot().await;
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
    assert_eq!(
        s["history"][0]["payload"]["observation"]["path"]["value"],
        "/owned/visit"
    );
    assert!(s["history"][0]["payload"].get("person_id").is_none());
}
#[sqlx::test]
async fn dns_cross_batch_raw_typed_change_conflicts_and_rolls_entire_batch_back(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let id = Uuid::new_v4();
    let e = f.dns_event(id, "EXAMPLE.TEST.", Utc::now());
    f.ingest_dns(f.dns_batch(vec![e.clone()])).await.unwrap();
    let before = f.snapshot().await;
    let mut changed = e;
    changed["name"] = json!("example.test");
    assert!(f
        .ingest_dns(f.dns_batch(vec![
            f.dns_event(Uuid::new_v4(), "example.test", Utc::now()),
            changed
        ]))
        .await
        .is_err());
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn proxy_instance_change_conflicts_even_after_source_payload_erasure(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let e = f.proxy_event(Uuid::new_v4(), Utc::now());
    f.ingest_proxy(f.proxy_batch(vec![e.clone()]))
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_proxy_events WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    let before = f.snapshot().await;
    let mut body = f.proxy_batch(vec![e]);
    body["worker_instance_id"] = json!(Uuid::new_v4());
    assert!(f.ingest_proxy(body).await.is_err());
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn source_history_outbox_cooldown_receipt_usage_outer_rollback_on_job_failure(pool: PgPool) {
    let f = Fixture::new(pool).await;
    sqlx::query("UPDATE network_alert_rules SET body=jsonb_set(body,'{cooldown_secs}','300') WHERE household_id=$1 AND id=$2").bind(f.hid).bind(f.rule).execute(&f.pool).await.unwrap();
    // Positive control earns a device bucket; DNS then attempts the distinct
    // unknown-device bucket and must reach the owned job-failure trigger.
    f.ingest_proxy(f.proxy_batch(vec![f.proxy_event(Uuid::new_v4(), Utc::now())]))
        .await
        .unwrap();
    let before = f.snapshot().await;
    assert_eq!(before["cooldown"].as_array().unwrap().len(), 1);
    assert_eq!(before["outbox"].as_array().unwrap().len(), 1);
    sqlx::raw_sql("CREATE SEQUENCE owned_job_failure_reached; CREATE FUNCTION owned_intake_job_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM nextval('owned_job_failure_reached'); RAISE EXCEPTION 'owned job rollback'; END; $$; CREATE TRIGGER owned_intake_job_failure BEFORE INSERT ON network_alert_outbox FOR EACH ROW EXECUTE FUNCTION owned_intake_job_failure();").execute(&f.pool).await.unwrap();
    assert!(f
        .ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .await
        .is_err());
    assert_eq!(f.snapshot().await, before);
    let reached: bool = sqlx::query_scalar("SELECT is_called FROM owned_job_failure_reached")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert!(reached);
}
#[sqlx::test]
async fn final_credential_usage_failure_rolls_actual_proxy_insert_and_alerts_back(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.snapshot().await;
    sqlx::raw_sql("CREATE FUNCTION owned_intake_usage_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned usage rollback'; END; $$; CREATE TRIGGER owned_intake_usage_failure BEFORE UPDATE OF last_used_at ON network_gateway_credentials FOR EACH ROW EXECUTE FUNCTION owned_intake_usage_failure();").execute(&f.pool).await.unwrap();
    assert!(f
        .ingest_proxy(f.proxy_batch(vec![f.proxy_event(Uuid::new_v4(), Utc::now())]))
        .await
        .is_err());
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn source_valid_underscore_dns_and_ipv6_proxy_remain_ingestible_without_fake_matches(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let client = reqwest::Client::new();
    let mut total = 0;
    // Maintain the historical test name while replacing obsolete suppression
    // assertions with real source-compatible HOST keyword/history assertions.
    for (is_dns, raw, canonical, host, pattern, path) in [
        (
            true,
            "_service.Example.test.",
            "_service.example.test",
            "_service.example.test",
            "_",
            "/feed",
        ),
        (true, "192.0.2.1", "192.0.2.1", "192.0.2.1", "192", "/feed"),
        (
            false,
            "https://[::1]",
            "https://[::1]",
            "[::1]",
            "[::1]",
            "/feed",
        ),
        (
            false,
            "https://192.0.2.1",
            "https://192.0.2.1",
            "192.0.2.1",
            "192",
            "/feed",
        ),
        (
            false,
            "https://[::ffff:192.0.2.1]",
            "https://[::ffff:c000:201]",
            "[::ffff:c000:201]",
            "c000",
            "/feed",
        ),
        (
            false,
            "https://_service.example.test",
            "https://_service.example.test",
            "_service.example.test",
            "_",
            "/feed",
        ),
        (
            false,
            "https://bücher.example",
            "https://xn--bcher-kva.example",
            "xn--bcher-kva.example",
            "xn--",
            "/feed",
        ),
        (
            false,
            "HTTPS://EXAMPLE.TEST:443/",
            "https://example.test",
            "example.test",
            "example",
            "/feed",
        ),
        (
            false,
            "https://example.test:8443",
            "https://example.test:8443",
            "example.test",
            "example",
            "/feed",
        ),
        (
            false,
            "https://cookie.example.test",
            "https://cookie.example.test",
            "cookie.example.test",
            "example",
            "/%61",
        ),
    ] {
        // Each independent host case gets the unchanged production router and
        // its own limiter. Three requests stay within its existing burst; the
        // household history and replay assertions still accumulate across cases.
        let owned = http(f.pool.clone()).await;
        f.configure_condition(json!({"kind":"keyword","target":"host","pattern":pattern,"case_insensitive":false,"match_mode":"substring"})).await;
        let eid = Uuid::new_v4();
        let body = if is_dns {
            f.dns_batch(vec![f.dns_event(eid, raw, Utc::now())])
        } else {
            let mut e = f.proxy_event(eid, Utc::now());
            e["origin"] = json!(raw);
            e["path"] = json!(path);
            f.proxy_batch(vec![e])
        };
        let (route, bearer) = if is_dns {
            ("dns", f.dns_bearer.as_str())
        } else {
            ("proxy", f.proxy_bearer.as_str())
        };
        let response = client
            .post(format!("{}/worker/network/{route}/events", owned.base))
            .header("authorization", bearer)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        total += 1;
        let before = f.snapshot().await;
        assert_eq!(before["guard"].as_array().unwrap().len(), total);
        assert_eq!(before["history"].as_array().unwrap().len(), total);
        assert_eq!(before["outbox"].as_array().unwrap().len(), total);
        let history = before["history"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["event_id"] == json!(eid))
            .unwrap();
        assert_eq!(history["payload"]["observation"]["host"], host);
        assert!(history["payload"].get("person_id").is_none());
        assert!(history["payload"].get("agent_id").is_none());
        assert!(history["payload"].get("screenshot").is_none());
        if is_dns {
            let source = before["dns"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["event_id"] == json!(eid))
                .unwrap();
            assert_eq!(source["name"], canonical);
            assert_eq!(history["payload"]["observation"]["host"], source["name"]);
        } else {
            let source = before["proxy"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["event_id"] == json!(eid))
                .unwrap();
            assert_eq!(source["payload"]["origin"], canonical);
            assert_eq!(source["payload"]["path"], path);
            assert_eq!(
                history["payload"]["observation"]["origin"],
                source["payload"]["origin"]
            );
            if path == "/%61" {
                assert_eq!(
                    history["payload"]["observation"]["path"]["state"],
                    "unavailable"
                );
            } else {
                assert_eq!(
                    history["payload"]["observation"]["path"]["value"],
                    source["payload"]["path"]
                );
            }
        }
        let mut fresh = body.clone();
        fresh["batch_id"] = json!(Uuid::new_v4());
        for replay in [&body, &fresh] {
            let response = client
                .post(format!("{}/worker/network/{route}/events", owned.base))
                .header("authorization", bearer)
                .json(replay)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), 200);
            let after = f.snapshot().await;
            for key in [
                "dns",
                "proxy",
                "guard",
                "history",
                "outbox",
                "evaluations",
                "cooldown",
            ] {
                assert_eq!(after[key], before[key], "source replay changed {key}");
            }
        }
    }
}
#[sqlx::test]
async fn token_wrong_transaction_and_reuse_are_refused(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut tx = f.pool.begin().await.unwrap();
    let ctx = super::network_alert_intake::lock_prefix(
        &mut tx,
        f.hid,
        f.dns,
        Some(&f.dns_bearer),
        "dns",
        super::gateway_auth::COMMAND_REPORT_DNS_EVENTS,
    )
    .await
    .unwrap()
    .unwrap();
    let now = Utc::now();
    let key = NetworkSourceKey::Dns {
        household_id: f.hid,
        event_id: Uuid::new_v4(),
    };
    let mut token =
        super::network_alert_intake::reserve(&mut tx, key.clone(), &"a".repeat(64), now, now)
            .await
            .unwrap()
            .unwrap();
    let input = alerts::RetainedAdmission {
        source_key: key,
        gateway_id: f.dns,
        device_id: None,
        observation: RetainedObservation::Dns {
            host: "example.test".into(),
        },
        decision: ObservedDecision::Blocked,
        category: CategoryEvidence::Unknown,
        observed_at: now,
        received_at: now,
        expires_at: now + Duration::days(1),
        payload_sha256: "a".repeat(64),
    };
    sqlx::query("INSERT INTO network_dns_events(household_id,gateway_id,event_id,observed_at,received_at,name,query_type,protocol,allow,reason_code,cache_state) VALUES($1,$2,$3,$4,$4,'example.test','A','udp',false,'household_default_deny','unknown')").bind(f.hid).bind(f.dns).bind(match &input.source_key {NetworkSourceKey::Dns {event_id,..}=>*event_id,_=>unreachable!()}).bind(now).execute(&mut *tx).await.unwrap();
    let mut other = f.pool.begin().await.unwrap();
    assert!(token.consume(&mut other, &input).await.is_err());
    other.rollback().await.unwrap();
    token.consume(&mut tx, &input).await.unwrap();
    assert!(token.consume(&mut tx, &input).await.is_err());
    let _ = ctx;
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn receipt_failure_rolls_source_and_guard_back_without_late_commit(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.snapshot().await;
    sqlx::raw_sql("CREATE FUNCTION owned_intake_receipt_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned receipt rollback'; END; $$; CREATE TRIGGER owned_intake_receipt_failure BEFORE INSERT ON network_dns_event_batches FOR EACH ROW EXECUTE FUNCTION owned_intake_receipt_failure();").execute(&f.pool).await.unwrap();
    assert!(f
        .ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .await
        .is_err());
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn guard_cap_backpressure_never_evicts_still_eligible_identity(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let stamp = Utc::now();
    sqlx::query("INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind) SELECT $1,'dns','00000000-0000-0000-0000-000000000000',md5($1::text||g::text)::uuid,$2,$3,$4,'dns_typed_v1' FROM generate_series(1,100000) g")
        .bind(f.hid).bind("a".repeat(64)).bind(stamp).bind(stamp+Duration::days(30)+Duration::seconds(60)).execute(&f.pool).await.unwrap();
    // A real 100,000-row workload no longer blocks core query capture.
    let count: i64 =
        sqlx::query_scalar("SELECT admissions FROM network_alert_usage WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(count, 100_000);
    assert_eq!(
        f.ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .await
        .unwrap()
        .inserted,
        1
    );
    let actual: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_alert_admissions WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(actual, 100_001);
    // Controlled full-ledger fixture, not a ten-million-row stress test.
    sqlx::query("UPDATE network_alert_usage SET admissions=$2 WHERE household_id=$1")
        .bind(f.hid)
        .bind(alerts::MAX_ADMISSIONS)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f
        .ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .await
        .is_err());
    let count_after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_alert_admissions WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(actual, count_after);
    let source: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_dns_events WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(source, 1);
}
#[sqlx::test]
async fn catalog_db_failure_rolls_back_actual_source_and_reserved_identity(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.snapshot().await;
    sqlx::query("DELETE FROM network_alert_catalog_generation WHERE id=1")
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f
        .ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .await
        .is_err());
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn equal_event_after_source_and_receipt_erasure_and_rule_edit_never_realerts(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let event = f.proxy_event(Uuid::new_v4(), Utc::now());
    f.ingest_proxy(f.proxy_batch(vec![event.clone()]))
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_proxy_events WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_proxy_event_batches WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE network_alert_rules SET revision=revision+1,body=jsonb_set(body,'{name}','\"owned edited rule\"') WHERE household_id=$1").bind(f.hid).execute(&f.pool).await.unwrap();
    let result = f.ingest_proxy(f.proxy_batch(vec![event])).await.unwrap();
    assert_eq!(result.inserted, 0);
    let s = f.snapshot().await;
    assert!(s["history"].as_array().unwrap().is_empty());
    assert!(s["outbox"].as_array().unwrap().is_empty());
    assert_eq!(s["guard"].as_array().unwrap().len(), 1);
}
#[sqlx::test]
async fn source_accepted_encoded_alias_is_retained_but_path_matching_is_unavailable(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut e = f.proxy_event(Uuid::new_v4(), Utc::now());
    e["path"] = json!("/%61");
    f.ingest_proxy(f.proxy_batch(vec![e])).await.unwrap();
    let s = f.snapshot().await;
    assert_eq!(s["proxy"][0]["payload"]["path"], "/%61");
    assert_eq!(
        s["history"][0]["payload"]["observation"]["path"]["state"],
        "unavailable"
    );
}
#[sqlx::test]
async fn foreign_household_device_rejection_rolls_reserved_proxy_identity_back(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.snapshot().await;
    let mut event = f.proxy_event(Uuid::new_v4(), Utc::now());
    event["device_id"] = json!(Uuid::new_v4());
    assert!(f.ingest_proxy(f.proxy_batch(vec![event])).await.is_err());
    assert_eq!(f.snapshot().await, before);
}
#[sqlx::test]
async fn explicit_worker_command_permission_is_not_inherited_from_other_grants(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let before = f.snapshot().await;
    let (id, secret) = super::gateway_service::issue_credential(
        &f.pool,
        f.hid,
        f.dns,
        f.admin,
        Utc::now() + Duration::hours(1),
        &["heartbeat".to_owned()],
    )
    .await
    .unwrap();
    let bearer = super::gateway_auth::format_bearer(id, &secret);
    assert!(super::dns_events_service::ingest(
        &f.pool,
        Some(&bearer),
        serde_json::from_value(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .unwrap(),
        Utc::now()
    )
    .await
    .is_err());
    let s = f.snapshot().await;
    assert_eq!(s["dns"], before["dns"]);
    assert_eq!(s["guard"], before["guard"]);
    assert_eq!(s["history"], before["history"]);
}

#[sqlx::test]
async fn actual_proxy_source_supports_exact_path_url_and_observable_keyword_conditions(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    for condition in [
        json!({"kind":"path","host":"example.test","path":"/owned","mode":"segment_prefix"}),
        json!({"kind":"url","origin":"https://example.test","path":"/owned/visit","mode":"exact"}),
        json!({"kind":"keyword","target":"observable_path","pattern":"visit","match_mode":"substring","case_insensitive":false}),
    ] {
        sqlx::query("UPDATE network_alert_rules SET revision=revision+1,body=jsonb_set(body,'{condition}',$3) WHERE household_id=$1 AND id=$2").bind(f.hid).bind(f.rule).bind(condition).execute(&f.pool).await.unwrap();
        f.ingest_proxy(f.proxy_batch(vec![f.proxy_event(Uuid::new_v4(), Utc::now())]))
            .await
            .unwrap();
    }
    let s = f.snapshot().await;
    assert_eq!(s["proxy"].as_array().unwrap().len(), 3);
    assert_eq!(s["history"].as_array().unwrap().len(), 3);
    assert_eq!(s["outbox"].as_array().unwrap().len(), 3);
}
#[sqlx::test]
async fn global_binding_approver_losing_household_grant_cannot_enqueue_new_jobs(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let recipient:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES($1,'owned-no-login','viewer') RETURNING id").bind(Uuid::new_v4().to_string()).fetch_one(&f.pool).await.unwrap();
    let holder:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES($1,'owned-no-login','viewer') RETURNING id").bind(Uuid::new_v4().to_string()).fetch_one(&f.pool).await.unwrap();
    sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_events'),($1,$3,'network_admin')").bind(f.hid).bind(recipient).bind(holder).execute(&f.pool).await.unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, f.hid).await.unwrap();
    let users = vec![f.admin, recipient];
    let _: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dashboard_users WHERE id=ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(&users)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    let ctx = alerts::PrelockedHousehold::after_caller_locks(&mut tx, f.hid, &users)
        .await
        .unwrap();
    let binding = alerts::create_binding(
        &mut tx,
        &ctx,
        f.admin,
        recipient,
        alerts::BindingDestination::GlobalProvider {
            provider_id: "webhook".into(),
            approved_by: f.admin,
        },
    )
    .await
    .unwrap();
    let settings = validate_rule(NetworkRuleWrite {
        family: AlertFamily::Network,
        name: "owned global binding, delivery disabled".into(),
        enabled: true,
        scope: NetworkScope::Household {},
        condition: NetworkCondition::Domain {
            host: "example.test".into(),
            mode: DomainMode::Suffix,
        },
        cooldown_secs: 0,
        recipient_binding_ids: vec![binding],
    })
    .unwrap();
    alerts::save_rule(
        &mut tx,
        &ctx,
        f.admin,
        Some((f.rule, 1)),
        settings,
        Utc::now(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(super::service::revoke_grant(
        &f.pool,
        f.hid,
        holder,
        f.admin,
        super::authz::NetworkGrant::Admin
    )
    .await
    .unwrap());
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let s = f.snapshot().await;
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
    assert!(s["outbox"].as_array().unwrap().is_empty());
}

#[sqlx::test]
async fn nil_dns_event_key_keeps_source_and_guard_without_matcher_history_on_http_replay(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let owned = http(f.pool.clone()).await;
    let client = reqwest::Client::new();
    let body = f.dns_batch(vec![f.dns_event(Uuid::nil(), "example.test", Utc::now())]);
    let mut fresh = body.clone();
    fresh["batch_id"] = json!(Uuid::new_v4());
    for request in [&body, &body, &fresh] {
        let response = client
            .post(format!("{}/worker/network/dns/events", owned.base))
            .header("authorization", f.dns_bearer.as_str())
            .json(request)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        let s = f.snapshot().await;
        assert_eq!(s["dns"].as_array().unwrap().len(), 1);
        assert_eq!(s["dns"][0]["event_id"], json!(Uuid::nil()));
        assert_eq!(s["guard"].as_array().unwrap().len(), 1);
        assert_eq!(s["guard"][0]["event_id"], json!(Uuid::nil()));
        for key in ["history", "outbox", "evaluations", "cooldown"] {
            assert!(s[key].as_array().unwrap().is_empty());
        }
    }
}

async fn assert_exact_usage(f: &Fixture) {
    let (actual,tracked):(Value,Value)=sqlx::query_as("SELECT jsonb_build_array((SELECT count(*) FROM network_alert_rules WHERE household_id=$1),(SELECT count(*) FROM network_alert_bindings WHERE household_id=$1),(SELECT count(*) FROM network_alert_admissions WHERE household_id=$1),(SELECT count(*) FROM network_alert_evaluations WHERE household_id=$1),(SELECT count(*) FROM network_alert_cooldowns WHERE household_id=$1),(SELECT count(*) FROM network_alert_history WHERE household_id=$1),(SELECT count(*) FROM network_alert_outbox WHERE household_id=$1)),jsonb_build_array(rules,bindings,admissions,evaluations,cooldowns,history,outbox) FROM network_alert_usage WHERE household_id=$1")
        .bind(f.hid).fetch_one(&f.pool).await.unwrap();
    assert_eq!(actual, tracked);
}

#[sqlx::test]
async fn usage_tracks_source_transactions_cascades_and_household_lifecycle(pool: PgPool) {
    let f = Fixture::new(pool).await;
    assert_exact_usage(&f).await;
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    assert_exact_usage(&f).await;
    // The outer transaction, not a reconciler, restores counters on rollback.
    let mut tx = f.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM network_alert_admissions WHERE household_id=$1")
        .bind(f.hid)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_exact_usage(&f).await;
    sqlx::query("DELETE FROM network_dns_events WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_exact_usage(&f).await;
    sqlx::query("DELETE FROM network_alert_admissions WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_exact_usage(&f).await;
    // Missing accounting is corruption: no unbounded fallback or partial source.
    sqlx::query("DELETE FROM network_alert_usage WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f
        .ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .await
        .is_err());
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_dns_events WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
    // Recreate correct accounting only for this owned fixture before deletion.
    sqlx::query("INSERT INTO network_alert_usage(household_id,rules,bindings) VALUES($1,1,1)")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_households WHERE id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM network_alert_usage WHERE household_id=$1)",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(!exists);
    let next = Fixture::new(f.pool.clone()).await;
    assert_exact_usage(&next).await;
}

#[sqlx::test]
async fn full_optional_history_keeps_http_query_and_guard_with_visible_once_only_gap(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let now = Utc::now();
    f.ingest_dns(f.dns_batch(vec![f.dns_event(Uuid::new_v4(), "example.test", now)]))
        .await
        .unwrap();
    // Real retained rows at the history cap, all still inside the five-minute
    // reader grace period. No synthetic count substitutes for this workload.
    sqlx::query("INSERT INTO network_alert_history(household_id,id,rule_id,rule_revision,source,source_gateway,event_id,gateway_id,observed_at,received_at,matched_at,expires_at,payload) SELECT household_id,gen_random_uuid(),gen_random_uuid(),1,source,source_gateway,event_id,gateway_id,observed_at,received_at,matched_at,expires_at,'{}'::jsonb FROM network_alert_history CROSS JOIN generate_series(1,4999) WHERE household_id=$1 LIMIT 4999")
        .bind(f.hid).execute(&f.pool).await.unwrap();
    assert_exact_usage(&f).await;
    let event = f.dns_event(Uuid::new_v4(), "example.test", Utc::now());
    let body = f.dns_batch(vec![event.clone()]);
    let owned = http(f.pool.clone()).await;
    let response = reqwest::Client::new()
        .post(format!("{}/worker/network/dns/events", owned.base))
        .header("authorization", &f.dns_bearer)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let s = f.snapshot().await;
    assert_eq!(s["dns"].as_array().unwrap().len(), 2);
    assert_eq!(s["guard"].as_array().unwrap().len(), 2);
    assert_eq!(s["history"].as_array().unwrap().len(), 5000);
    assert_eq!(s["evaluations"].as_array().unwrap().len(), 1);
    assert_eq!(s["outbox"].as_array().unwrap().len(), 1);
    let skipped: i32 = sqlx::query_scalar(
        "SELECT skipped_observations FROM network_alert_usage WHERE household_id=$1",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(skipped, 1);
    assert_exact_usage(&f).await;
    // Capacity can recover, but skipped sources never create delayed alerts.
    sqlx::query("DELETE FROM network_alert_history WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    let result = f.ingest_dns(f.dns_batch(vec![event])).await.unwrap();
    assert_eq!(result.inserted, 0);
    let history: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_alert_history WHERE household_id=$1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(history, 0);
    let skipped_again: i32 = sqlx::query_scalar(
        "SELECT skipped_observations FROM network_alert_usage WHERE household_id=$1",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(skipped_again, 1);
    assert_exact_usage(&f).await;
    // A receipt error still rolls back source, guard AND skip accounting.
    sqlx::query("UPDATE network_alert_usage SET history=5000 WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    let before = f.snapshot().await;
    sqlx::raw_sql("CREATE FUNCTION owned_skip_receipt_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned receipt rollback'; END; $$; CREATE TRIGGER owned_skip_receipt_failure BEFORE INSERT ON network_dns_event_batches FOR EACH ROW EXECUTE FUNCTION owned_skip_receipt_failure();").execute(&f.pool).await.unwrap();
    assert!(f
        .ingest_dns(f.dns_batch(vec![f.dns_event(
            Uuid::new_v4(),
            "example.test",
            Utc::now()
        )]))
        .await
        .is_err());
    assert_eq!(f.snapshot().await, before);
    let skipped_final: i32 = sqlx::query_scalar(
        "SELECT skipped_observations FROM network_alert_usage WHERE household_id=$1",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(skipped_final, 1);
}

#[sqlx::test]
async fn diagnostic_eviction_does_not_remove_identity_or_realert_erased_source(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let event = f.dns_event(Uuid::new_v4(), "unmatched.test", Utc::now());
    f.ingest_dns(f.dns_batch(vec![event.clone()]))
        .await
        .unwrap();
    let mut conn = f.pool.acquire().await.unwrap();
    assert_eq!(
        super::network_alert_db::prune_evaluation_diagnostics(&mut conn, f.hid, 64)
            .await
            .unwrap(),
        1
    );
    drop(conn);
    assert_exact_usage(&f).await;
    sqlx::query("DELETE FROM network_dns_events WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_dns_event_batches WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    f.configure_condition(json!({"kind":"domain","host":"unmatched.test","mode":"exact"}))
        .await;
    assert_eq!(
        f.ingest_dns(f.dns_batch(vec![event]))
            .await
            .unwrap()
            .inserted,
        0
    );
    let s = f.snapshot().await;
    assert_eq!(s["guard"].as_array().unwrap().len(), 1);
    assert!(s["history"].as_array().unwrap().is_empty());
    assert!(s["evaluations"].as_array().unwrap().is_empty());
    assert_exact_usage(&f).await;
}

#[sqlx::test]
async fn completed_history_rolls_out_but_active_delivery_and_foreign_home_are_pinned(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let other = Fixture::new(pool).await;
    let now = Utc::now();
    for home in [&f, &other] {
        home.ingest_dns(home.dns_batch(vec![home.dns_event(Uuid::new_v4(), "example.test", now)]))
            .await
            .unwrap();
    }
    // Move match receipt time only; source validity and payload are untouched.
    sqlx::query("UPDATE network_alert_history SET matched_at=$2 WHERE household_id IN ($1,$3)")
        .bind(f.hid)
        .bind(now - Duration::minutes(6))
        .bind(other.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    let mut conn = f.pool.acquire().await.unwrap();
    assert_eq!(
        super::network_alert_db::prune_completed_history(&mut conn, f.hid, now)
            .await
            .unwrap(),
        0
    );
    drop(conn);
    sqlx::query("UPDATE network_alert_outbox SET state='terminal' WHERE household_id=$1")
        .bind(f.hid)
        .execute(&f.pool)
        .await
        .unwrap();
    let mut conn = f.pool.acquire().await.unwrap();
    assert_eq!(
        super::network_alert_db::prune_completed_history(&mut conn, f.hid, now)
            .await
            .unwrap(),
        1
    );
    drop(conn);
    assert_exact_usage(&f).await;
    assert_exact_usage(&other).await;
    let foreign: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_alert_history WHERE household_id=$1")
            .bind(other.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(foreign, 1);
}
