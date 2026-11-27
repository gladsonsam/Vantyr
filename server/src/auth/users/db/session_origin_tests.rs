//! Persistence/locking tests, not a substitute for callback token-validation tests.
use super::*;
use chrono::Duration;

async fn user(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'unusable-test-hash', 'viewer') RETURNING id")
        .bind(Uuid::new_v4().to_string())
        .fetch_one(pool).await.unwrap()
}

async fn oidc(pool: &PgPool, owner: Uuid, token: &str) -> i64 {
    dashboard_oidc_session_create(
        pool,
        token,
        owner,
        Utc::now() + Duration::hours(1),
        None,
        "csrf",
        "https://idp.example/",
        "validated-subject",
    )
    .await
    .unwrap();
    dashboard_session_get_user_with_id(pool, token)
        .await
        .unwrap()
        .unwrap()
        .session_id
}

async fn checked(
    pool: &PgPool,
    id: i64,
    owner: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<OidcOrigin>> {
    let mut tx = pool.begin().await?;
    let origin = live_oidc_origin_on_conn(&mut tx, id, owner, now).await?;
    tx.commit().await?;
    Ok(origin)
}

#[sqlx::test]
async fn local_and_unknown_sessions_never_gain_oidc_from_account_links(pool: PgPool) {
    let owner = user(&pool).await;
    super::super::identities::dashboard_identity_upsert(
        &pool,
        "https://idp.example/",
        "linked-subject",
        owner,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    dashboard_session_create(
        &pool,
        "local",
        owner,
        Utc::now() + Duration::hours(1),
        None,
        "csrf",
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO dashboard_sessions (token_sha256_hex,user_id,expires_at,csrf_token) VALUES ('unknown',$1,NOW()+INTERVAL '1 hour','csrf')")
        .bind(owner).execute(&pool).await.unwrap();
    for (token, expected) in [("local", "local"), ("unknown", "unknown")] {
        let row = dashboard_session_get_user_with_id(&pool, token)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.user_id, owner);
        assert!(checked(&pool, row.session_id, owner, Utc::now())
            .await
            .unwrap()
            .is_none());
        let method: String =
            sqlx::query_scalar("SELECT authentication_method FROM dashboard_sessions WHERE id=$1")
                .bind(row.session_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(method, expected);
    }
}

#[sqlx::test]
async fn exact_oidc_origin_rejects_wrong_user_and_expiry(pool: PgPool) {
    let owner = user(&pool).await;
    let other = user(&pool).await;
    let id = oidc(&pool, owner, "oidc").await;
    let origin = checked(&pool, id, owner, Utc::now())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.session_id, id);
    assert!(origin.expires_at > Utc::now());
    assert!(checked(&pool, id, other, Utc::now())
        .await
        .unwrap()
        .is_none());
    assert!(checked(&pool, id, owner, Utc::now() + Duration::hours(2))
        .await
        .unwrap()
        .is_none());
    assert!(checked(&pool, id + 1, owner, Utc::now())
        .await
        .unwrap()
        .is_none());
}

#[sqlx::test]
async fn origin_is_immutable_and_cannot_extend_expiry(pool: PgPool) {
    let owner = user(&pool).await;
    let id = oidc(&pool, owner, "immutable").await;
    for change in 0..4 {
        // Each error has its own implicit transaction, so later checks still run.
        let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new("UPDATE dashboard_sessions SET ");
        match change {
            0 => {
                query.push("authentication_method='local',oidc_issuer=NULL,oidc_subject=NULL");
            }
            1 => {
                query.push("oidc_subject='replacement'");
            }
            2 => {
                query.push("expires_at=expires_at+INTERVAL '1 second'");
            }
            _ => {
                query.push("token_sha256_hex='replacement'");
            }
        }
        query.push(" WHERE id=").push_bind(id);
        let error = query.build().execute(&pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("P0001")
        );
    }
    dashboard_session_touch(&pool, "immutable").await.unwrap();
    sqlx::query("UPDATE dashboard_sessions SET expires_at=NOW()-INTERVAL '1 second' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(checked(&pool, id, owner, Utc::now())
        .await
        .unwrap()
        .is_none());
}

#[sqlx::test]
async fn logout_and_user_revocation_do_not_revive_after_new_login(pool: PgPool) {
    let owner = user(&pool).await;
    let old = oidc(&pool, owner, "old").await;
    dashboard_session_delete(&pool, "old").await.unwrap();
    let new = oidc(&pool, owner, "new").await;
    assert_ne!(new, old);
    assert!(checked(&pool, old, owner, Utc::now())
        .await
        .unwrap()
        .is_none());
    assert!(checked(&pool, new, owner, Utc::now())
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        dashboard_sessions_delete_for_user(&pool, owner)
            .await
            .unwrap(),
        1
    );
    assert!(checked(&pool, new, owner, Utc::now())
        .await
        .unwrap()
        .is_none());
}

#[sqlx::test]
async fn malformed_oidc_origin_cannot_be_inserted_or_promoted(pool: PgPool) {
    let owner = user(&pool).await;
    assert!(dashboard_oidc_session_create(
        &pool,
        "bad",
        owner,
        Utc::now() + Duration::hours(1),
        None,
        "csrf",
        "",
        "subject"
    )
    .await
    .is_err());
    let invalid = sqlx::query("INSERT INTO dashboard_sessions (token_sha256_hex,user_id,expires_at,csrf_token,authentication_method,authenticated_at) VALUES ('missing-origin',$1,NOW()+INTERVAL '1 hour','csrf','oidc',NOW())")
        .bind(owner).execute(&pool).await.unwrap_err();
    assert_eq!(
        invalid.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
    sqlx::query("INSERT INTO dashboard_sessions (token_sha256_hex,user_id,expires_at,csrf_token) VALUES ('historical',$1,NOW()+INTERVAL '1 hour','csrf')")
        .bind(owner).execute(&pool).await.unwrap();
    let promoted=sqlx::query("UPDATE dashboard_sessions SET authentication_method='oidc',oidc_issuer='https://idp.example/',oidc_subject='subject',authenticated_at=NOW() WHERE token_sha256_hex='historical'")
        .execute(&pool).await.unwrap_err();
    assert_eq!(
        promoted.as_database_error().unwrap().code().as_deref(),
        Some("P0001")
    );
}

struct AbortTask(tokio::task::AbortHandle);
impl Drop for AbortTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn wait_for_blocker(pool: &PgPool, blocked: i32, blocker: i32) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT $1 = ANY(pg_blocking_pids($2))")
                .bind(blocker)
                .bind(blocked)
                .fetch_one(pool)
                .await
                .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("database must observe the intended lock wait");
}

#[sqlx::test]
async fn expiry_is_rechecked_after_unchanged_row_lock_wait(pool: PgPool) {
    let owner = user(&pool).await;
    let id = oidc(&pool, owner, "wait-expiry").await;
    // Keep the tuple unchanged while its short remaining lifetime elapses.
    sqlx::query("UPDATE dashboard_sessions SET expires_at=clock_timestamp()+INTERVAL '1 second' WHERE id=$1")
        .bind(id).execute(&pool).await.unwrap();
    let mut locker = pool.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *locker)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM dashboard_sessions WHERE id=$1 FOR UPDATE")
        .bind(id)
        .execute(&mut *locker)
        .await
        .unwrap();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let worker_pool = pool.clone();
    let task = tokio::spawn(async move {
        let mut tx = worker_pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        sender.send(pid).unwrap();
        let result = live_oidc_origin_on_conn(&mut tx, id, owner, Utc::now())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        result
    });
    let _abort = AbortTask(task.abort_handle());
    let blocked = receiver.await.unwrap();
    wait_for_blocker(&pool, blocked, blocker).await;
    sqlx::query("SELECT pg_sleep(1.1)")
        .execute(&mut *locker)
        .await
        .unwrap();
    let expired: bool = sqlx::query_scalar(
        "SELECT expires_at <= clock_timestamp() FROM dashboard_sessions WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut *locker)
    .await
    .unwrap();
    assert!(expired);
    locker.commit().await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
}

#[sqlx::test]
async fn origin_share_lock_serializes_logout_until_decision_commits(pool: PgPool) {
    let owner = user(&pool).await;
    let id = oidc(&pool, owner, "wait-logout").await;
    let mut decision = pool.begin().await.unwrap();
    assert!(
        live_oidc_origin_on_conn(&mut decision, id, owner, Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *decision)
        .await
        .unwrap();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let worker_pool = pool.clone();
    let task = tokio::spawn(async move {
        let mut conn = worker_pool.acquire().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        sender.send(pid).unwrap();
        sqlx::query("DELETE FROM dashboard_sessions WHERE id=$1")
            .bind(id)
            .execute(&mut *conn)
            .await
            .unwrap();
    });
    let _abort = AbortTask(task.abort_handle());
    wait_for_blocker(&pool, receiver.await.unwrap(), blocker).await;
    decision.commit().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert!(checked(&pool, id, owner, Utc::now())
        .await
        .unwrap()
        .is_none());
}

#[sqlx::test]
async fn origin_lookup_refuses_autocommit_without_retained_lock(pool: PgPool) {
    let owner = user(&pool).await;
    let id = oidc(&pool, owner, "autocommit").await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        live_oidc_origin_on_conn(&mut conn, id, owner, Utc::now()).await,
        Err(sqlx::Error::Protocol(_))
    ));
}

#[sqlx::test(migrations = false)]
async fn upgrade_preserves_legacy_dashboard_access_without_oidc_promotion(pool: PgPool) {
    let all = sqlx::migrate!("./migrations");
    let before = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|migration| migration.version <= 88)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    before.run(&pool).await.unwrap();
    let owner = user(&pool).await;
    sqlx::query("INSERT INTO dashboard_sessions (token_sha256_hex,user_id,expires_at,csrf_token) VALUES ('pre-origin',$1,NOW()+INTERVAL '1 hour','csrf')")
        .bind(owner).execute(&pool).await.unwrap();
    super::super::identities::dashboard_identity_upsert(
        &pool,
        "https://idp.example/",
        "linked-before-upgrade",
        owner,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let original: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(s) FROM dashboard_sessions s WHERE token_sha256_hex='pre-origin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    all.run(&pool).await.unwrap();
    let recovered: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(s) FROM dashboard_sessions s WHERE token_sha256_hex='pre-origin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for (key, value) in original.as_object().unwrap() {
        assert_eq!(
            &recovered[key], value,
            "upgrade must preserve legacy field {key}"
        );
    }
    assert_eq!(recovered["authentication_method"], "unknown");
    assert!(recovered["oidc_issuer"].is_null());
    assert!(recovered["oidc_subject"].is_null());
    assert!(recovered["authenticated_at"].is_null());
    let legacy = dashboard_session_get_user_with_id(&pool, "pre-origin")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(legacy.user_id, owner, "ordinary dashboard access survives");
    assert!(checked(&pool, legacy.session_id, owner, Utc::now())
        .await
        .unwrap()
        .is_none());
    let fresh = oidc(&pool, owner, "post-upgrade").await;
    assert_ne!(fresh, legacy.session_id);
    assert!(checked(&pool, fresh, owner, Utc::now())
        .await
        .unwrap()
        .is_some());
    assert!(checked(&pool, legacy.session_id, owner, Utc::now())
        .await
        .unwrap()
        .is_none());
}

#[sqlx::test]
async fn bulk_revocation_waits_for_sorted_origin_decision_then_removes_all(pool: PgPool) {
    let owner = user(&pool).await;
    let first = oidc(&pool, owner, "bulk-first").await;
    let second = oidc(&pool, owner, "bulk-second").await;
    assert!(first < second);
    let mut decision = pool.begin().await.unwrap();
    for id in [first, second] {
        assert!(
            live_oidc_origin_on_conn(&mut decision, id, owner, Utc::now())
                .await
                .unwrap()
                .is_some()
        );
    }
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *decision)
        .await
        .unwrap();
    let worker_pool = pool.clone();
    let task = tokio::spawn(async move {
        dashboard_sessions_delete_for_user(&worker_pool, owner)
            .await
            .unwrap()
    });
    let _abort = AbortTask(task.abort_handle());
    tokio::time::timeout(std::time::Duration::from_secs(3),async {
        loop {
            let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity a WHERE a.datname=current_database() AND a.wait_event_type='Lock' AND a.query LIKE 'SELECT id FROM dashboard_sessions WHERE user_id%' AND $1 = ANY(pg_blocking_pids(a.pid)))")
                .bind(blocker).fetch_one(&pool).await.unwrap();
            if waiting { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.expect("actual bulk deletion must wait behind the origin decision");
    decision.commit().await.unwrap();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap(),
        2
    );
    for id in [first, second] {
        assert!(checked(&pool, id, owner, Utc::now())
            .await
            .unwrap()
            .is_none());
    }
}
