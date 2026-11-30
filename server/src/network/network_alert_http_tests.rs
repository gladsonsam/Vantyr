//! One real HTTP authoring -> scoped worker ingest -> retained alert flow.
//! No browser permission, provider send or complete-traffic claim.
use axum::{middleware::from_fn_with_state, Router};
use chrono::{Duration, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::{net::SocketAddr, sync::Arc};
use uuid::Uuid;

struct Http {
    base: String,
    client: reqwest::Client,
    token: String,
    csrf: String,
    task: tokio::task::JoinHandle<()>,
    push: Option<super::network_alert_push::Handle>,
}
impl Drop for Http {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Http {
    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> reqwest::Response {
        let request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .header("cookie", format!("session={}", self.token))
            .header("x-csrf-token", &self.csrf);
        match body {
            Some(body) => request.json(&body),
            None => request,
        }
        .send()
        .await
        .unwrap()
    }
}
async fn http(pool: PgPool, user: Uuid) -> Http {
    http_with_sender(pool, user, None).await
}
async fn http_with_sender(
    pool: PgPool,
    user: Uuid,
    sender: Option<crate::notify::network_push::Sender>,
) -> Http {
    http_with_spool(pool, user, sender, None).await
}
async fn http_with_spool(
    pool: PgPool,
    user: Uuid,
    sender: Option<crate::notify::network_push::Sender>,
    directory: Option<&std::path::Path>,
) -> Http {
    let token = format!("owned-alert-session-{}", Uuid::new_v4());
    let csrf = format!("owned-alert-csrf-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_session_create(
        &pool,
        &hash,
        user,
        Utc::now() + Duration::hours(1),
        None,
        &csrf,
    )
    .await
    .unwrap();
    let mut state = crate::test_support::app_state(pool);
    if let Some(directory) = directory {
        Arc::get_mut(&mut state)
            .unwrap()
            .settings
            .screen_history_dir = directory.to_owned();
    }
    Arc::get_mut(&mut state).unwrap().settings.vapid_public_key =
        sender.as_ref().map(|sender| sender.public_key().to_owned());
    let push = sender.map(|sender| {
        super::network_alert_push::start(
            state.db.clone(),
            sender,
            state.notify_hub.network_delivery_flag(),
        )
    });
    let app = Router::new()
        .nest(
            "/api",
            super::network_alert_routes()
                .merge(super::dns_events_routes())
                .merge(super::home_categories::routes())
                .merge(crate::platform::push::routes()),
        )
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .merge(super::worker_routes())
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    Http {
        base: format!("http://{address}"),
        client: reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap(),
        token,
        csrf,
        task,
        push,
    }
}

#[sqlx::test]
async fn category_setup_requires_current_instance_admin_and_recovers_stale_progress(pool: PgPool) {
    let fixture = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let http = http(pool.clone(), fixture.admin).await;
    let path = format!("/api/network/households/{}/category-setup", fixture.hid);
    let response = http.request(Method::GET, &path, None).await;
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let view: Value = response.json().await.unwrap();
    assert_eq!(view["can_prepare"], true);
    assert_eq!(view["ready"], false);
    assert_eq!(
        http.request(Method::POST, &path, Some(json!({"approved":false})))
            .await
            .status()
            .as_u16(),
        400
    );
    assert_eq!(
        http.client
            .post(format!("{}{path}", http.base))
            .header("cookie", format!("session={}", http.token))
            .json(&json!({"approved":true}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        403
    );
    // A real held PG advisory lease is busy; a stale persisted marker alone
    // must be recoverable rather than permanently disabling the setup button.
    let mut lease = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1,1)")
        .bind(crate::web_activity::url_categorization::IMPORT_LOCK)
        .execute(&mut *lease)
        .await
        .unwrap();
    sqlx::query("UPDATE url_categorization_job SET state='downloading' WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    let view: Value = http
        .request(Method::GET, &path, None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(view["phase"], "downloading");
    assert_eq!(
        http.request(Method::POST, &path, Some(json!({"approved":true})))
            .await
            .status()
            .as_u16(),
        409
    );
    lease.rollback().await.unwrap();
    let view: Value = http
        .request(Method::GET, &path, None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(view["phase"], "interrupted");
    assert_eq!(view["update_failed"], true);
    sqlx::query("UPDATE dashboard_users SET role='operator' WHERE id=$1")
        .bind(fixture.admin)
        .execute(&pool)
        .await
        .unwrap();
    let view: Value = http
        .request(Method::GET, &path, None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(view["can_prepare"], false);
    assert_eq!(view["unavailable_reason"], "instance_admin_required");
    assert_eq!(
        http.request(Method::POST, &path, Some(json!({"approved":true})))
            .await
            .status()
            .as_u16(),
        403
    );
    sqlx::query("UPDATE dashboard_users SET role='admin' WHERE id=$1")
        .bind(fixture.admin)
        .execute(&pool)
        .await
        .unwrap();
    let custom = "https://categories.example.test/owned.tar.gz";
    sqlx::query("UPDATE url_categorization_settings SET source_url=$1 WHERE id=1")
        .bind(custom)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        http.request(Method::POST, &path, Some(json!({"approved":true})))
            .await
            .status()
            .as_u16(),
        409
    );
    let settings: (bool, String) =
        sqlx::query_as("SELECT enabled,source_url FROM url_categorization_settings WHERE id=1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        settings,
        (false, custom.to_owned()),
        "No denied request may enable or replace shared settings"
    );
    sqlx::query("DELETE FROM dashboard_sessions WHERE user_id=$1")
        .bind(fixture.admin)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        http.request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        401
    );
}

#[sqlx::test]
#[ignore = "Explicit full public dataset download/import gate; uses only an owned disposable PG"]
async fn category_parent_http_prepares_real_public_archive_and_reports_ready(pool: PgPool) {
    let fixture = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let http = http_with_spool(pool.clone(), fixture.admin, None, Some(directory.path())).await;
    let path = format!("/api/network/households/{}/category-setup", fixture.hid);
    let before: Vec<(Uuid,i64,String)> = sqlx::query_as("SELECT household_id,config_version,body_sha256 FROM network_dns_management_config ORDER BY household_id").fetch_all(&pool).await.unwrap();
    let response = http
        .request(Method::POST, &path, Some(json!({"approved":true})))
        .await;
    assert_eq!(response.status().as_u16(), 202);
    tokio::time::timeout(std::time::Duration::from_secs(1200), async {
        loop {
            let response = http.request(Method::GET, &path, None).await;
            assert_eq!(response.status().as_u16(), 200);
            let view: Value = response.json().await.unwrap();
            assert!(!view["update_failed"].as_bool().unwrap(), "{view}");
            if view["phase"] == "ready" {
                assert_eq!(view["ready"], true);
                assert!(view["category_count"].as_i64().unwrap() > 40);
                assert!(view["last_updated_at"].is_string());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    })
    .await
    .expect("Full public category preparation must finish within its bound");
    let domains: i64 = sqlx::query_scalar("SELECT count(*) FROM url_category_domain_entries")
        .fetch_one(&pool)
        .await
        .unwrap();
    let urls: i64 = sqlx::query_scalar("SELECT count(*) FROM url_category_url_entries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(domains > 1_000_000 && urls > 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM url_categorization_release WHERE active"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
    let after: Vec<(Uuid,i64,String)> = sqlx::query_as("SELECT household_id,config_version,body_sha256 FROM network_dns_management_config ORDER BY household_id").fetch_all(&pool).await.unwrap();
    assert_eq!(
        before, after,
        "Preparing classification must not publish new DNS blocking settings"
    );
    // Prove that the imported release reaches an actual parent-authored alert,
    // rather than treating entry counts as proof of product integration.
    let domain: String = sqlx::query_scalar("SELECT e.domain FROM url_category_domain_entries e JOIN url_categories c ON c.id=e.category_id WHERE c.key='adult' ORDER BY e.domain LIMIT 1")
        .fetch_one(&pool).await.unwrap();
    let base = format!("/api/network/households/{}", fixture.hid);
    let rule = json!({"family":"network","name":"Imported category","enabled":true,
        "scope":{"kind":"household"},"condition":{"kind":"blocked_category","category_key":"adult"},
        "cooldown_secs":0,"recipient_binding_ids":[]});
    let response = http
        .request(Method::POST, &format!("{base}/alert-rules"), Some(rule))
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let rule: Value = response.json().await.unwrap();
    let blocked = fixture.dns_event(Uuid::new_v4(), &domain, Utc::now());
    let mut allowed = fixture.dns_event(Uuid::new_v4(), &domain, Utc::now());
    allowed["allow"] = json!(true);
    allowed["reason_code"] = json!("household_default_allow");
    let unknown = fixture.dns_event(
        Uuid::new_v4(),
        &format!("{}.invalid", Uuid::new_v4().simple()),
        Utc::now(),
    );
    let response = http
        .client
        .post(format!("{}/worker/network/dns/events", http.base))
        .header("authorization", &fixture.dns_bearer)
        .json(&fixture.dns_batch(vec![blocked, allowed, unknown]))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let page: Value = http
        .request(Method::GET, &format!("{base}/alert-history"), None)
        .await
        .json()
        .await
        .unwrap();
    let matches: Vec<_> = page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["history"]["rule_id"] == rule["id"])
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "Only the imported, known-category blocked observation matches"
    );
    let category = &matches[0]["history"]["category"];
    assert_eq!(category["state"], "known");
    assert_eq!(category["provenance"]["key"], "adult");
    let sha = crate::web_activity::url_categorization::db::lists::active_release_sha(&pool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        category["provenance"]["classifier_id"],
        json!(format!("ut1:{sha}"))
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    eprintln!("full_category_import_domains={domains} urls={urls}");
}

#[sqlx::test]
async fn parent_http_alert_rules_match_retained_dns_and_connect_without_inventing_delivery(
    pool: PgPool,
) {
    let fixture = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    sqlx::query("DELETE FROM network_alert_rules WHERE household_id=$1")
        .bind(fixture.hid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_alert_bindings WHERE household_id=$1")
        .bind(fixture.hid)
        .execute(&pool)
        .await
        .unwrap();
    // Household administration is sufficient; no platform admin or person proof.
    sqlx::query("UPDATE dashboard_users SET role='operator' WHERE id=$1")
        .bind(fixture.admin)
        .execute(&pool)
        .await
        .unwrap();
    let http = http(pool.clone(), fixture.admin).await;
    let base = format!("/api/network/households/{}", fixture.hid);
    let capability = http
        .request(Method::GET, &format!("{base}/alert-capabilities"), None)
        .await;
    assert_eq!(capability.status().as_u16(), 200);
    let capability: Value = capability.json().await.unwrap();
    assert_eq!(capability["can_configure"], true);
    assert_eq!(capability["external_delivery_enabled"], false);

    let create_binding = json!({"kind":"user_push","recipient_user_id":fixture.admin});
    let response = http
        .request(
            Method::POST,
            &format!("{base}/alert-bindings"),
            Some(create_binding.clone()),
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let binding: Value = response.json().await.unwrap();
    assert_eq!(
        http.request(
            Method::POST,
            &format!("{base}/alert-bindings"),
            Some(create_binding.clone())
        )
        .await
        .status()
        .as_u16(),
        409
    );
    let settings = json!({"family":"network","name":"Watch website","enabled":true,"scope":{"kind":"household"},"condition":{"kind":"domain","host":"watch.test","mode":"suffix"},"cooldown_secs":0,"recipient_binding_ids":[binding["id"]]});
    let no_csrf = http
        .client
        .post(format!("{}{base}/alert-rules", http.base))
        .header("cookie", format!("session={}", http.token))
        .json(&settings)
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status().as_u16(), 403);
    let response = http
        .request(
            Method::POST,
            &format!("{base}/alert-rules"),
            Some(settings.clone()),
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let saved: Value = response.json().await.unwrap();
    assert_eq!(saved["revision"], 1);
    let rule_id = saved["id"].as_str().unwrap();

    let dns = fixture.dns_batch(vec![fixture.dns_event(
        Uuid::new_v4(),
        "watch.test",
        Utc::now(),
    )]);
    let response = http
        .client
        .post(format!("{}/worker/network/dns/events", http.base))
        .header("authorization", &fixture.dns_bearer)
        .json(&dns)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let mut connect = fixture.proxy_event(Uuid::new_v4(), Utc::now());
    connect["visibility"] = json!("connect");
    connect["method"] = json!("CONNECT");
    connect["origin"] = json!("connect://watch.test:443");
    connect["path"] = json!("");
    let response = http
        .client
        .post(format!("{}/worker/network/proxy/events", http.base))
        .header("authorization", &fixture.proxy_bearer)
        .json(&fixture.proxy_batch(vec![connect]))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let history_path = format!("{base}/alert-history");
    assert_eq!(
        http.client
            .get(format!("{}{history_path}", http.base))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        401
    );
    let response = http.request(Method::GET, &history_path, None).await;
    assert_eq!(response.status().as_u16(), 200);
    let page: Value = response.json().await.unwrap();
    let rows = page["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["state"] == "available"
        && row["history"]["observation"]["host"] == "watch.test"
        && row["history"]["delivery"]["pending"] == 1
        && row["history"]["delivery"]["delivered"] == 0));
    let connection = rows
        .iter()
        .find(|row| row["history"]["observation"]["visibility"] == "connect")
        .unwrap();
    assert_eq!(
        connection["history"]["observation"]["path"]["state"],
        "unavailable"
    );
    assert_eq!(
        page["coverage"]["completeness"],
        "incomplete_observations_only"
    );
    assert!(page["next"].is_null());

    let mut changed = settings;
    changed["condition"]["host"] = json!("other.test");
    let update = json!({"expected_revision":1,"rule":changed});
    assert_eq!(
        http.request(
            Method::PUT,
            &format!("{base}/alert-rules/{rule_id}"),
            Some(update.clone())
        )
        .await
        .status()
        .as_u16(),
        200
    );
    assert_eq!(
        http.request(
            Method::PUT,
            &format!("{base}/alert-rules/{rule_id}"),
            Some(update)
        )
        .await
        .status()
        .as_u16(),
        409
    );
    let old: Value = http
        .request(Method::GET, &history_path, None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        old["rows"][0]["history"]["match_snapshot"]["condition"]["host"],
        "watch.test"
    );
    let binding_id = binding["id"].as_str().unwrap();
    assert_eq!(
        http.request(
            Method::POST,
            &format!("{base}/alert-bindings/{binding_id}/disable"),
            Some(json!({"family":"network"}))
        )
        .await
        .status()
        .as_u16(),
        200
    );
    assert_eq!(
        http.request(
            Method::POST,
            &format!("{base}/alert-bindings"),
            Some(create_binding)
        )
        .await
        .status()
        .as_u16(),
        409
    );
    let cancelled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_alert_outbox WHERE household_id=$1 AND state='cancelled'",
    )
    .bind(fixture.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        cancelled, 2,
        "Disabling a binding must not revive old deliveries"
    );
    assert_eq!(
        http.request(
            Method::DELETE,
            &format!("{base}/alert-rules/{rule_id}"),
            Some(json!({"family":"network","expected_revision":1}))
        )
        .await
        .status()
        .as_u16(),
        409
    );
    assert_eq!(
        http.request(
            Method::DELETE,
            &format!("{base}/alert-rules/{rule_id}"),
            Some(json!({"family":"network","expected_revision":2}))
        )
        .await
        .status()
        .as_u16(),
        200
    );

    sqlx::query("UPDATE network_grants SET grant_name='network_events' WHERE household_id=$1 AND user_id=$2 AND grant_name='network_admin'").bind(fixture.hid).bind(fixture.admin).execute(&pool).await.unwrap();
    assert_eq!(
        http.request(Method::GET, &history_path, None)
            .await
            .status()
            .as_u16(),
        200
    );
    assert_eq!(
        http.request(Method::GET, &format!("{base}/alert-rules"), None)
            .await
            .status()
            .as_u16(),
        403
    );
    assert_eq!(
        http.request(
            Method::GET,
            &format!("/api/network/households/{}/alert-history", Uuid::new_v4()),
            None
        )
        .await
        .status()
        .as_u16(),
        403
    );
    sqlx::query("UPDATE dashboard_sessions SET expires_at=clock_timestamp()-INTERVAL '1 second' WHERE user_id=$1").bind(fixture.admin).execute(&pool).await.unwrap();
    assert_eq!(
        http.request(Method::GET, &history_path, None)
            .await
            .status()
            .as_u16(),
        401
    );
}

#[sqlx::test]
async fn parent_pausing_or_removing_alert_recipients_cancels_only_unsent_jobs(pool: PgPool) {
    let fixture = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let http = http(pool.clone(), fixture.admin).await;
    let rule_path = format!(
        "/api/network/households/{}/alert-rules/{}",
        fixture.hid, fixture.rule
    );
    let mut rule: Value = http
        .request(Method::GET, &rule_path, None)
        .await
        .json()
        .await
        .unwrap();
    let original_recipients = rule["settings"]["recipient_binding_ids"].clone();
    assert_eq!(original_recipients.as_array().unwrap().len(), 1);
    // A second Home's jobs are outside this settings change even with the same
    // event name. This uses the real worker admission, not inserted outbox rows.
    let other = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    for f in [&fixture, &other] {
        let response = http
            .client
            .post(format!("{}/worker/network/dns/events", http.base))
            .header("authorization", &f.dns_bearer)
            .json(&f.dns_batch(vec![f.dns_event(
                Uuid::new_v4(),
                "example.test",
                Utc::now(),
            )]))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
    }
    let states = |home| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT state FROM network_alert_outbox WHERE household_id=$1 ORDER BY id",
            )
            .bind(home)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(states(fixture.hid).await, vec!["pending"]);
    rule["settings"]["recipient_binding_ids"] = json!([]);
    let response = http
        .request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":0,"rule":rule["settings"]})),
        )
        .await;
    assert_eq!(response.status().as_u16(), 400);
    assert_eq!(
        states(fixture.hid).await,
        vec!["pending"],
        "invalid CAS cannot cancel a job"
    );
    let response = http
        .request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":1,"rule":rule["settings"]})),
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(states(fixture.hid).await, vec!["cancelled"]);
    assert_eq!(states(other.hid).await, vec!["pending"]);

    // Explicitly re-adding a recipient applies to future matches only.
    rule["settings"]["recipient_binding_ids"] = original_recipients;
    assert_eq!(
        http.request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":2,"rule":rule["settings"]}))
        )
        .await
        .status()
        .as_u16(),
        200
    );
    assert_eq!(states(fixture.hid).await, vec!["cancelled"]);
    for _ in 0..2 {
        let response = http
            .client
            .post(format!("{}/worker/network/dns/events", http.base))
            .header("authorization", &fixture.dns_bearer)
            .json(&fixture.dns_batch(vec![fixture.dns_event(
                Uuid::new_v4(),
                "example.test",
                Utc::now(),
            )]))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
    }
    let jobs: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM network_alert_outbox WHERE household_id=$1 AND state='pending' ORDER BY id",
    )
    .bind(fixture.hid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(jobs.len(), 2);
    sqlx::query(
        "UPDATE network_alert_outbox SET state='delivered' WHERE household_id=$1 AND id=$2",
    )
    .bind(fixture.hid)
    .bind(jobs[0])
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE network_alert_outbox SET state='sending',lease_id=$3,lease_until=clock_timestamp()+INTERVAL '30 seconds' WHERE household_id=$1 AND id=$2")
        .bind(fixture.hid).bind(jobs[1]).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
    rule["settings"]["enabled"] = json!(false);
    // A stale, otherwise valid update must leave the in-flight lease alone.
    assert_eq!(
        http.request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":2,"rule":rule["settings"]}))
        )
        .await
        .status()
        .as_u16(),
        409
    );
    let sending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_alert_outbox WHERE household_id=$1 AND state='sending'",
    )
    .bind(fixture.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sending, 1);
    assert_eq!(
        http.request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":3,"rule":rule["settings"]}))
        )
        .await
        .status()
        .as_u16(),
        200
    );
    let outcomes: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT id,state,lease_id FROM network_alert_outbox WHERE household_id=$1 ORDER BY id",
    )
    .bind(fixture.hid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        outcomes.iter().filter(|(_, s, _)| s == "cancelled").count(),
        2
    );
    assert!(outcomes.iter().all(|(_, _, lease)| lease.is_none()));
    assert!(outcomes
        .iter()
        .any(|(id, state, _)| *id == jobs[0] && state == "delivered"));
    rule["settings"]["enabled"] = json!(true);
    assert_eq!(
        http.request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":4,"rule":rule["settings"]}))
        )
        .await
        .status()
        .as_u16(),
        200
    );
    let after: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT id,state,lease_id FROM network_alert_outbox WHERE household_id=$1 ORDER BY id",
    )
    .bind(fixture.hid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        outcomes, after,
        "re-enabling cannot revive old jobs or change completed delivery"
    );
    let history: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_alert_history WHERE household_id=$1")
            .bind(fixture.hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(history, 3, "settings changes preserve immutable matches");
}

#[sqlx::test]
async fn parent_category_alerts_require_real_server_classification_and_blocked_decisions(
    pool: PgPool,
) {
    let fixture = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let http = http(pool.clone(), fixture.admin).await;
    let base = format!("/api/network/households/{}", fixture.hid);
    let category_id: i64 = sqlx::query_scalar(
        "INSERT INTO url_categories(key,enabled) VALUES('parent-alert-category',true) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO url_category_labels(key,label_en,description_en) VALUES('parent-alert-category','Parent category','Owned test category')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO url_category_overrides_domain(category_id,domain) VALUES($1,'classified.test')")
        .bind(category_id).execute(&pool).await.unwrap();
    let response = http
        .request(Method::GET, &format!("{base}/alert-categories"), None)
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let catalog: Value = response.json().await.unwrap();
    assert_eq!(catalog["classifier_enabled"], false);
    assert!(catalog["categories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["key"] == "parent-alert-category" && c["label"] == "Parent category"));
    assert_eq!(
        http.client
            .get(format!("{}{base}/alert-categories", http.base))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        401
    );
    assert_eq!(
        http.request(
            Method::GET,
            &format!(
                "/api/network/households/{}/alert-categories",
                Uuid::new_v4()
            ),
            None
        )
        .await
        .status()
        .as_u16(),
        403
    );
    sqlx::query("UPDATE url_categorization_settings SET enabled=true WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    let settings = json!({"family":"network","name":"Parent category blocked","enabled":true,"scope":{"kind":"household"},"condition":{"kind":"blocked_category","category_key":"parent-alert-category"},"cooldown_secs":0,"recipient_binding_ids":[]});
    let response = http
        .request(Method::POST, &format!("{base}/alert-rules"), Some(settings))
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let saved: Value = response.json().await.unwrap();
    let blocked = fixture.dns_event(Uuid::new_v4(), "classified.test", Utc::now());
    let mut allowed = fixture.dns_event(Uuid::new_v4(), "classified.test", Utc::now());
    allowed["allow"] = json!(true);
    allowed["reason_code"] = json!("household_default_allow");
    let unknown = fixture.dns_event(Uuid::new_v4(), "unclassified.test", Utc::now());
    let response = http
        .client
        .post(format!("{}/worker/network/dns/events", http.base))
        .header("authorization", &fixture.dns_bearer)
        .json(&fixture.dns_batch(vec![blocked, allowed, unknown]))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let page: Value = http
        .request(Method::GET, &format!("{base}/alert-history"), None)
        .await
        .json()
        .await
        .unwrap();
    let rows = page["rows"].as_array().unwrap();
    assert_eq!(
        rows.len(),
        1,
        "only the server-classified blocked observation may match"
    );
    let match_ = &rows[0]["history"];
    assert_eq!(match_["rule_id"], saved["id"]);
    assert_eq!(match_["decision"], "blocked");
    assert_eq!(match_["category"]["state"], "known");
    assert_eq!(
        match_["category"]["provenance"]["key"],
        "parent-alert-category"
    );
    assert_eq!(
        match_["category"]["provenance"]["classifier_id"],
        "network-domain-override-v1"
    );
    assert_eq!(
        match_["match_snapshot"]["condition"]["kind"],
        "blocked_category"
    );
    // Current classification enriches both allowed and blocked rows without
    // changing their stored decisions or retroactively changing alert evidence.
    let events_path = format!("{base}/dns/events");
    let response = http.request(Method::GET, &events_path, None).await;
    assert_eq!(response.status().as_u16(), 200);
    let events: Value = response.json().await.unwrap();
    assert_eq!(events["rows"].as_array().unwrap().len(), 3);
    for row in events["rows"].as_array().unwrap() {
        if row["domain"] == "classified.test" {
            assert_eq!(
                row["current_category"]["provenance"]["key"],
                "parent-alert-category"
            );
            assert_eq!(row["current_category"]["provenance"]["basis"], "domain");
        } else {
            assert_eq!(row["current_category"]["state"], "unknown");
        }
        assert!(
            row["block_category"].is_null(),
            "A custom domain category must not invent a blocking list"
        );
    }
    sqlx::query("UPDATE url_categories SET enabled=false WHERE id=$1")
        .bind(category_id)
        .execute(&pool)
        .await
        .unwrap();
    let changed: Value = http
        .request(Method::GET, &events_path, None)
        .await
        .json()
        .await
        .unwrap();
    for (old, new) in events["rows"]
        .as_array()
        .unwrap()
        .iter()
        .zip(changed["rows"].as_array().unwrap())
    {
        assert_eq!(new["current_category"]["state"], "unknown");
        for field in [
            "event_id",
            "domain",
            "allow",
            "effect",
            "reason_code",
            "policy_revision",
            "block_category",
            "block_list_title",
        ] {
            assert_eq!(
                old[field], new[field],
                "Current categorization must not rewrite {field}"
            );
        }
    }
    let history: Value = http
        .request(Method::GET, &format!("{base}/alert-history"), None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        history["rows"][0]["history"]["category"], match_["category"],
        "Alert keeps capture-time evidence"
    );
    sqlx::query("UPDATE network_grants SET grant_name='network_events' WHERE household_id=$1 AND user_id=$2")
        .bind(fixture.hid).bind(fixture.admin).execute(&pool).await.unwrap();
    assert_eq!(
        http.request(Method::GET, &format!("{base}/alert-categories"), None)
            .await
            .status()
            .as_u16(),
        403
    );
    assert_eq!(
        http.request(Method::GET, &format!("{base}/alert-history"), None)
            .await
            .status()
            .as_u16(),
        200
    );
}

fn push_keys() -> crate::config::VapidConfig {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use p256::elliptic_curve::{sec1::ToSec1Point, Generate};
    let secret = p256::SecretKey::generate();
    crate::config::VapidConfig {
        public_key: URL_SAFE_NO_PAD.encode(secret.public_key().to_sec1_point(false).as_bytes()),
        private_key: URL_SAFE_NO_PAD.encode(secret.to_bytes()),
        subject: "mailto:parent@example.test".into(),
    }
}
fn browser(name: &str) -> Value {
    browser_with_secret(name).0
}
fn browser_with_secret(name: &str) -> (Value, p256::SecretKey) {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use p256::elliptic_curve::{sec1::ToSec1Point, Generate};
    let secret = p256::SecretKey::generate();
    (
        json!({"endpoint":format!("https://push.example.test/push/{name}"),"keys":{"p256dh":URL_SAFE_NO_PAD.encode(secret.public_key().to_sec1_point(false).as_bytes()),"auth":URL_SAFE_NO_PAD.encode([17;16])}}),
        secret,
    )
}
async fn push_receiver() -> (
    String,
    String,
    super::dns_events_worker_e2e_tests::Guard,
    tokio::sync::mpsc::Receiver<(axum::http::HeaderMap, axum::body::Bytes)>,
) {
    let (send, receive) = tokio::sync::mpsc::channel(16);
    let router = Router::new().route(
        "/push/{name}",
        axum::routing::post(
            move |axum::extract::Path(name): axum::extract::Path<String>,
                  headers: axum::http::HeaderMap,
                  body: axum::body::Bytes| {
                let send = send.clone();
                async move {
                    send.send((headers, body)).await.unwrap();
                    if name == "retry" {
                        axum::http::StatusCode::TOO_MANY_REQUESTS
                    } else if name == "gone" {
                        axum::http::StatusCode::GONE
                    } else {
                        axum::http::StatusCode::CREATED
                    }
                }
            },
        ),
    );
    let (url, ca, guard) = super::dns_events_worker_e2e_tests::owned_tls_receiver(router).await;
    (url, ca, guard, receive)
}

#[sqlx::test]
async fn parent_opt_in_dispatches_an_encrypted_hint_then_authorizes_current_recipient_details(
    pool: PgPool,
) {
    use crate::notify::network_push::Sender;
    let fixture = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let (receiver, ca, _guard, mut received) = push_receiver().await;
    let sender = Sender::for_owned_tls(
        pool.clone(),
        &push_keys(),
        "https://push.example.test",
        &receiver,
        &ca,
    )
    .unwrap();
    let mut http = http_with_sender(pool.clone(), fixture.admin, Some(sender)).await;
    let base = format!("/api/network/households/{}", fixture.hid);
    let (subscription, browser_secret) = browser_with_secret("accepted");
    let no_csrf = http
        .client
        .post(format!("{}{base}/alert-browser", http.base))
        .header("cookie", format!("session={}", http.token))
        .json(&subscription)
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status().as_u16(), 403);
    let response = http
        .request(
            Method::POST,
            &format!("{base}/alert-browser"),
            Some(subscription.clone()),
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let enrolled: Value = response.json().await.unwrap();
    assert!(!enrolled["binding_id"].is_null());
    assert!(
        crate::platform::push::db::all_web_push_subscriptions(&pool)
            .await
            .unwrap()
            .is_empty(),
        "network consent must not join the global agent broadcast"
    );
    let first:(i64,chrono::DateTime<Utc>)=sqlx::query_as("SELECT material_revision,material_changed_at FROM web_push_subscriptions WHERE endpoint=$1")
        .bind(subscription["endpoint"].as_str().unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(
        http.request(
            Method::POST,
            &format!("{base}/alert-browser"),
            Some(subscription.clone())
        )
        .await
        .status()
        .as_u16(),
        200
    );
    let refreshed:(i64,chrono::DateTime<Utc>)=sqlx::query_as("SELECT material_revision,material_changed_at FROM web_push_subscriptions WHERE endpoint=$1")
        .bind(subscription["endpoint"].as_str().unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(
        first, refreshed,
        "idempotent registration must not freshen material or cancel delivery"
    );
    let batch = fixture.dns_batch(vec![fixture.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]);
    assert_eq!(
        http.client
            .post(format!("{}/worker/network/dns/events", http.base))
            .header("authorization", &fixture.dns_bearer)
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    let (headers, ciphertext) =
        tokio::time::timeout(std::time::Duration::from_secs(25), received.recv())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(headers["content-encoding"], "aes128gcm");
    assert!(headers["authorization"]
        .to_str()
        .unwrap()
        .starts_with("vapid "));
    assert!(ciphertext.len() > 86 && !ciphertext.windows(12).any(|v| v == b"example.test"));
    let (job,target)=tokio::time::timeout(std::time::Duration::from_secs(10),async {
        loop {
            let row:Option<(Uuid,Uuid)>=sqlx::query_as("SELECT job_id,id FROM network_alert_push_targets WHERE household_id=$1 AND state='accepted'")
                .bind(fixture.hid).fetch_optional(&pool).await.unwrap();
            if let Some(row)=row {break row}
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }).await.unwrap();
    let mut auth = web_push_native::Auth::default();
    auth.copy_from_slice(&[17; 16]);
    let hint: Value = serde_json::from_slice(
        &web_push_native::decrypt(ciphertext.to_vec(), &browser_secret, &auth).unwrap(),
    )
    .unwrap();
    assert_eq!(hint.as_object().unwrap().len(), 5);
    assert_eq!(hint["kind"], "network_alert");
    assert_eq!(hint["household_id"], fixture.hid.to_string());
    assert_eq!(hint["delivery_id"], job.to_string());
    assert_eq!(hint["target_id"], target.to_string());
    let path = format!("{base}/alert-deliveries/{job}?target_id={target}");
    let response = http.request(Method::GET, &path, None).await;
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let details: Value = response.json().await.unwrap();
    assert_eq!(details["body"], "example.test");
    assert_eq!(details["url"], format!("/network/alerts/{}", fixture.hid));
    assert_eq!(
        http.client
            .get(format!("{}{path}", http.base))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        401
    );
    let viewer:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES($1,'owned','operator') RETURNING id")
        .bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_events')").bind(fixture.hid).bind(viewer).execute(&pool).await.unwrap();
    let other = http_with_sender(pool.clone(), viewer, None).await;
    let status: Value = http
        .request(
            Method::POST,
            "/api/push/subscription-status",
            Some(json!({"endpoint":subscription["endpoint"]})),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(status["registered"], true);
    assert_eq!(status["agent_registered"], false);
    assert_eq!(status["network_registered"], true);
    let status: Value = other
        .request(
            Method::POST,
            "/api/push/subscription-status",
            Some(json!({"endpoint":subscription["endpoint"]})),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(status["registered"], false);
    assert_eq!(status["agent_registered"], false);
    assert_eq!(status["network_registered"], false);
    assert_eq!(
        other
            .request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        403,
        "events access is not recipient ownership"
    );
    assert_eq!(
        http.request(
            Method::GET,
            &format!("{base}/alert-deliveries/{job}?target_id={}", Uuid::new_v4()),
            None
        )
        .await
        .status()
        .as_u16(),
        403
    );
    assert_eq!(
        http.request(
            Method::POST,
            &format!("{base}/alert-browser"),
            Some(browser("late"))
        )
        .await
        .status()
        .as_u16(),
        200
    );
    assert_eq!(
        http.client
            .post(format!("{}/worker/network/dns/events", http.base))
            .header("authorization", &fixture.dns_bearer)
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_alert_push_targets WHERE household_id=$1 AND job_id=$2",
    )
    .bind(fixture.hid)
    .bind(job)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        count, 1,
        "late enrollment and replay cannot add historical targets"
    );
    let rule_path = format!("{base}/alert-rules/{}", fixture.rule);
    let mut rule: Value = http
        .request(Method::GET, &rule_path, None)
        .await
        .json()
        .await
        .unwrap();
    rule["settings"]["enabled"] = json!(false);
    assert_eq!(
        http.request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":1,"rule":rule["settings"]}))
        )
        .await
        .status()
        .as_u16(),
        200
    );
    assert_eq!(
        http.request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        403
    );
    rule["settings"]["enabled"] = json!(true);
    assert_eq!(
        http.request(
            Method::PUT,
            &rule_path,
            Some(json!({"expected_revision":2,"rule":rule["settings"]}))
        )
        .await
        .status()
        .as_u16(),
        200
    );
    assert_eq!(
        http.request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        403,
        "reenabling cannot reauthorize an old accepted hint"
    );
    http.push.take().unwrap().stop().await;
    let capability: Value = http
        .request(Method::GET, &format!("{base}/alert-capabilities"), None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(capability["external_delivery_enabled"], false);
}

#[sqlx::test]
async fn parent_push_targets_do_not_resend_successes_or_revive_reassigned_and_erased_sources(
    pool: PgPool,
) {
    use super::network_alert_push as push;
    use crate::notify::network_push::{Outcome, Sender};
    let fixture = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let (receiver, ca, _guard, mut received) = push_receiver().await;
    let keys = push_keys();
    let sender = Sender::for_owned_tls(
        pool.clone(),
        &keys,
        "https://push.example.test",
        &receiver,
        &ca,
    )
    .unwrap();
    let background = Sender::for_owned_tls(
        pool.clone(),
        &keys,
        "https://push.example.test",
        &receiver,
        &ca,
    )
    .unwrap();
    let mut http = http_with_sender(pool.clone(), fixture.admin, Some(background)).await;
    let base = format!("/api/network/households/{}", fixture.hid);
    let accepted = browser("accepted");
    let retry = browser("retry");
    for body in [&accepted, &retry] {
        assert_eq!(
            http.request(
                Method::POST,
                &format!("{base}/alert-browser"),
                Some(body.clone())
            )
            .await
            .status()
            .as_u16(),
            200
        );
    }
    // Drive the exact owned claim/prepare/send/finish seam without racing the
    // scheduler, to place a subscription change at the I/O boundary.
    http.push.take().unwrap().stop().await;
    let event = fixture.dns_event(Uuid::new_v4(), "example.test", Utc::now());
    let batch = fixture.dns_batch(vec![event]);
    assert_eq!(
        http.client
            .post(format!("{}/worker/network/dns/events", http.base))
            .header("authorization", &fixture.dns_bearer)
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    for _ in 0..2 {
        let claim = push::claim(&pool, fixture.hid).await.unwrap().unwrap();
        let (sub, hint) = push::prepare(&pool, &claim).await.unwrap().unwrap();
        let result = sender.send(&sub, &hint).await;
        push::finish(&pool, &claim, result).await.unwrap();
    }
    let accepted_target:(Uuid,Uuid,i32)=sqlx::query_as("SELECT job_id,id,attempts FROM network_alert_push_targets WHERE household_id=$1 AND state='accepted'").bind(fixture.hid).fetch_one(&pool).await.unwrap();
    assert_eq!(accepted_target.2, 1);
    let retry_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_alert_push_targets WHERE household_id=$1 AND state='retry'",
    )
    .bind(fixture.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retry_count, 1);
    sqlx::query("UPDATE network_alert_push_targets SET available_at=clock_timestamp() WHERE household_id=$1 AND state='retry'").bind(fixture.hid).execute(&pool).await.unwrap();
    sqlx::query(
        "UPDATE network_alert_outbox SET available_at=clock_timestamp() WHERE household_id=$1",
    )
    .bind(fixture.hid)
    .execute(&pool)
    .await
    .unwrap();
    let claim = push::claim(&pool, fixture.hid).await.unwrap().unwrap();
    assert_ne!(claim.target, accepted_target.1);
    let new_owner:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES($1,'owned','operator') RETURNING id")
        .bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
    crate::platform::push::db::upsert_web_push_subscription(
        &pool,
        new_owner,
        retry["endpoint"].as_str().unwrap(),
        retry["keys"]["p256dh"].as_str().unwrap(),
        retry["keys"]["auth"].as_str().unwrap(),
        None,
    )
    .await
    .unwrap();
    assert!(push::prepare(&pool, &claim).await.unwrap().is_none());
    push::finish(&pool, &claim, Outcome::Accepted)
        .await
        .unwrap();
    let stale: String = sqlx::query_scalar(
        "SELECT state FROM network_alert_push_targets WHERE household_id=$1 AND id=$2",
    )
    .bind(fixture.hid)
    .bind(claim.target)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stale, "cancelled");
    let path = format!(
        "{base}/alert-deliveries/{}?target_id={}",
        accepted_target.0, accepted_target.1
    );
    assert_eq!(
        http.request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        200,
        "one browser failure must not hide another browser's accepted alert"
    );
    let attempts: i32 = sqlx::query_scalar(
        "SELECT attempts FROM network_alert_push_targets WHERE household_id=$1 AND id=$2",
    )
    .bind(fixture.hid)
    .bind(accepted_target.1)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(attempts, 1);
    assert!(received.try_recv().is_ok());
    assert!(received.try_recv().is_ok());
    assert!(received.try_recv().is_err());
    // The next actual event is claimed, then its source privacy hook erases the
    // history. A stale success can neither recreate a target nor expose details.
    let event_id = Uuid::new_v4();
    let batch = fixture.dns_batch(vec![fixture.dns_event(
        event_id,
        "example.test",
        Utc::now(),
    )]);
    assert_eq!(
        http.client
            .post(format!("{}/worker/network/dns/events", http.base))
            .header("authorization", &fixture.dns_bearer)
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    let claim = push::claim(&pool, fixture.hid).await.unwrap().unwrap();
    let mut tx = pool.begin().await.unwrap();
    super::network_alert_application::lock_household_users(&mut tx, fixture.hid, &[])
        .await
        .unwrap();
    super::network_alert_db::erase_source_payload(
        &mut tx,
        fixture.hid,
        &super::network_alert_db::SourceIdentity {
            source: "dns",
            source_gateway: Uuid::nil(),
            event_id,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(push::prepare(&pool, &claim).await.unwrap().is_none());
    push::finish(&pool, &claim, Outcome::Accepted)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_alert_push_targets WHERE household_id=$1 AND job_id=$2",
    )
    .bind(fixture.hid)
    .bind(claim.job)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn browser_consent_for_another_home_does_not_authorize_an_admin_created_recipient(
    pool: PgPool,
) {
    use super::network_alert_push as push;
    use crate::notify::network_push::Sender;
    let home = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let elsewhere = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_events')")
        .bind(home.hid).bind(elsewhere.admin).execute(&pool).await.unwrap();
    let (receiver, ca, _guard, mut received) = push_receiver().await;
    let keys = push_keys();
    let make_sender = || {
        Sender::for_owned_tls(
            pool.clone(),
            &keys,
            "https://push.example.test",
            &receiver,
            &ca,
        )
        .unwrap()
    };
    let mut recipient = http_with_sender(pool.clone(), elsewhere.admin, Some(make_sender())).await;
    let admin = http(pool.clone(), home.admin).await;
    let browser = browser("accepted");
    assert_eq!(
        recipient
            .request(
                Method::POST,
                &format!("/api/network/households/{}/alert-browser", elsewhere.hid),
                Some(browser.clone())
            )
            .await
            .status()
            .as_u16(),
        200
    );
    recipient.push.take().unwrap().stop().await;
    let base = format!("/api/network/households/{}", home.hid);
    let response = admin
        .request(
            Method::POST,
            &format!("{base}/alert-bindings"),
            Some(json!({"kind":"user_push","recipient_user_id":elsewhere.admin})),
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let binding: Value = response.json().await.unwrap();
    let rule_path = format!("{base}/alert-rules/{}", home.rule);
    let mut rule: Value = admin
        .request(Method::GET, &rule_path, None)
        .await
        .json()
        .await
        .unwrap();
    rule["settings"]["recipient_binding_ids"] = json!([binding["id"]]);
    assert_eq!(
        admin
            .request(
                Method::PUT,
                &rule_path,
                Some(json!({"expected_revision":1,"rule":rule["settings"]}))
            )
            .await
            .status()
            .as_u16(),
        200
    );
    let batch = home.dns_batch(vec![home.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]);
    assert_eq!(
        admin
            .client
            .post(format!("{}/worker/network/dns/events", admin.base))
            .header("authorization", &home.dns_bearer)
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    assert!(push::claim(&pool, home.hid).await.unwrap().is_none());
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_alert_push_targets WHERE household_id=$1")
            .bind(home.hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
    assert!(
        received.try_recv().is_err(),
        "no provider request without recipient consent for this Home"
    );

    // The same signed-in recipient now opts into THIS Home. Only later events
    // may target it; the administrator still cannot read their delivery details.
    let mut recipient = http_with_sender(pool.clone(), elsewhere.admin, Some(make_sender())).await;
    assert_eq!(
        recipient
            .request(
                Method::POST,
                &format!("{base}/alert-browser"),
                Some(browser)
            )
            .await
            .status()
            .as_u16(),
        200
    );
    recipient.push.take().unwrap().stop().await;
    let batch = home.dns_batch(vec![home.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]);
    assert_eq!(
        admin
            .client
            .post(format!("{}/worker/network/dns/events", admin.base))
            .header("authorization", &home.dns_bearer)
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    let claim = push::claim(&pool, home.hid).await.unwrap().unwrap();
    let (sub, hint) = push::prepare(&pool, &claim).await.unwrap().unwrap();
    let outcome = make_sender().send(&sub, &hint).await;
    assert_eq!(outcome, crate::notify::network_push::Outcome::Accepted);
    push::finish(&pool, &claim, outcome).await.unwrap();
    let path = format!(
        "{base}/alert-deliveries/{}?target_id={}",
        claim.job, claim.target
    );
    assert_eq!(
        recipient
            .request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        200
    );
    assert_eq!(
        admin
            .request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        403
    );
}

#[sqlx::test]
async fn expired_browser_channel_requires_explicit_reconnect_and_late_gone_preserves_rekey(
    pool: PgPool,
) {
    use super::network_alert_push as push;
    use crate::notify::network_push::{Outcome, Sender};
    let f = super::network_alert_intake_tests::Fixture::new(pool.clone()).await;
    let (receiver, ca, _guard, mut received) = push_receiver().await;
    let keys = push_keys();
    let sender = || {
        Sender::for_owned_tls(
            pool.clone(),
            &keys,
            "https://push.example.test",
            &receiver,
            &ca,
        )
        .unwrap()
    };
    let mut h = http_with_sender(pool.clone(), f.admin, Some(sender())).await;
    let base = format!("/api/network/households/{}", f.hid);
    let gone = browser("gone");
    assert_eq!(
        h.request(
            Method::POST,
            &format!("{base}/alert-browser"),
            Some(gone.clone())
        )
        .await
        .status()
        .as_u16(),
        200
    );
    for endpoint in [
        "http://push.example.test/private",
        "https://127.0.0.1/private",
        "https://push.example.test:444/private",
    ] {
        let mut invalid = gone.clone();
        invalid["endpoint"] = json!(endpoint);
        assert_eq!(
            h.request(Method::POST, "/api/push/subscribe", Some(invalid))
                .await
                .status()
                .as_u16(),
            400
        );
    }
    // This owned browser also explicitly chooses agent notifications. A physical
    // channel rejected by the provider is dead for both uses.
    assert_eq!(
        h.request(Method::POST, "/api/push/subscribe", Some(gone.clone()))
            .await
            .status()
            .as_u16(),
        200
    );
    let status: Value = h
        .request(
            Method::POST,
            "/api/push/subscription-status",
            Some(json!({"endpoint":gone["endpoint"]})),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        status,
        json!({"registered":true,"agent_registered":true,"network_registered":true})
    );
    h.push.take().unwrap().stop().await;
    let old_event = f.dns_event(Uuid::new_v4(), "example.test", Utc::now());
    f.ingest_dns(f.dns_batch(vec![old_event.clone()]))
        .await
        .unwrap();
    let old = push::claim(&pool, f.hid).await.unwrap().unwrap();
    let (sub, hint) = push::prepare(&pool, &old).await.unwrap().unwrap();
    let outcome = sender().send(&sub, &hint).await;
    assert_eq!(outcome, Outcome::Gone);
    push::finish(&pool, &old, outcome).await.unwrap();
    let status: Value = h
        .request(
            Method::POST,
            "/api/push/subscription-status",
            Some(json!({"endpoint":gone["endpoint"]})),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        status,
        json!({"registered":false,"agent_registered":false,"network_registered":false})
    );
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM web_push_subscriptions WHERE id=$1)")
            .bind(sub.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!exists);
    let old_path = format!(
        "{base}/alert-deliveries/{}?target_id={}",
        old.job, old.target
    );
    assert_eq!(
        h.request(Method::GET, &old_path, None)
            .await
            .status()
            .as_u16(),
        403
    );
    push::finish(&pool, &old, Outcome::Accepted).await.unwrap();
    assert_eq!(
        h.request(Method::GET, &old_path, None)
            .await
            .status()
            .as_u16(),
        403
    );

    // A new explicit enrollment creates new material, never a target for old
    // history, and network-only enrollment does not restore agent consent.
    let mut reconnect = http_with_sender(pool.clone(), f.admin, Some(sender())).await;
    let fresh = browser("reconnected");
    assert_eq!(
        reconnect
            .request(
                Method::POST,
                &format!("{base}/alert-browser"),
                Some(fresh.clone())
            )
            .await
            .status()
            .as_u16(),
        200
    );
    reconnect.push.take().unwrap().stop().await;
    let status: Value = reconnect
        .request(
            Method::POST,
            "/api/push/subscription-status",
            Some(json!({"endpoint":fresh["endpoint"]})),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        status,
        json!({"registered":true,"agent_registered":false,"network_registered":true})
    );
    assert_eq!(
        f.ingest_dns(f.dns_batch(vec![old_event]))
            .await
            .unwrap()
            .inserted,
        0
    );
    assert!(push::claim(&pool, f.hid).await.unwrap().is_none());
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let new = push::claim(&pool, f.hid).await.unwrap().unwrap();
    assert_ne!(old.target, new.target);
    let (new_sub, new_hint) = push::prepare(&pool, &new).await.unwrap().unwrap();
    assert_ne!(sub.id, new_sub.id);
    let outcome = sender().send(&new_sub, &new_hint).await;
    assert_eq!(outcome, Outcome::Accepted);
    push::finish(&pool, &new, outcome).await.unwrap();
    let path = format!(
        "{base}/alert-deliveries/{}?target_id={}",
        new.job, new.target
    );
    assert_eq!(
        reconnect
            .request(Method::GET, &path, None)
            .await
            .status()
            .as_u16(),
        200
    );
    assert_eq!(
        reconnect
            .request(Method::GET, &old_path, None)
            .await
            .status()
            .as_u16(),
        403
    );

    // Both dispatch paths must preserve material replaced while a request is
    // in flight. This deliberately supplies the stale Gone completion.
    f.ingest_dns(f.dns_batch(vec![f.dns_event(
        Uuid::new_v4(),
        "example.test",
        Utc::now(),
    )]))
    .await
    .unwrap();
    let race = push::claim(&pool, f.hid).await.unwrap().unwrap();
    let (stale, _) = push::prepare(&pool, &race).await.unwrap().unwrap();
    let mut rekey = http_with_sender(pool.clone(), f.admin, Some(sender())).await;
    let replacement = browser("reconnected");
    assert_eq!(
        rekey
            .request(
                Method::POST,
                &format!("{base}/alert-browser"),
                Some(replacement.clone())
            )
            .await
            .status()
            .as_u16(),
        200
    );
    rekey.push.take().unwrap().stop().await;
    push::finish(&pool, &race, Outcome::Gone).await.unwrap();
    crate::platform::push::db::prune_web_push_subscription(&pool, &stale)
        .await
        .unwrap();
    let actual: String =
        sqlx::query_scalar("SELECT p256dh FROM web_push_subscriptions WHERE id=$1")
            .bind(stale.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(actual, replacement["keys"]["p256dh"].as_str().unwrap());
    assert!(received.try_recv().is_ok());
    assert!(received.try_recv().is_ok());
    assert!(received.try_recv().is_err());
}
