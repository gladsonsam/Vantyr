//! SOURCE ONLY: declared under auth users db for future isolated validation.
//! Publisher callers are integrated in source; migration/runtime acceptance
//! still requires the paired root gate and ordered account-lifecycle work.
//! Ordinary sequential storage/helper regressions; no public service acceptance.

use super::users::live_policy_publisher_on_conn;
use sqlx::PgPool;
use uuid::Uuid;

async fn user(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'unusable-test-hash', 'viewer') RETURNING id")
        .bind(Uuid::new_v4().to_string())
        .fetch_one(pool).await.unwrap()
}

async fn household(pool: &PgPool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO network_households (name) VALUES ('publisher storage fixture') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn policy(pool: &PgPool, hid: Uuid, publisher: Option<Uuid>) {
    // Structural storage fixture only: not a publicly authorized typed policy.
    sqlx::query("INSERT INTO network_policies (household_id, revision, schema_version, body, body_sha256, source_kind, rolled_back_from_revision, published_at, published_by) VALUES ($1, 1, 1, $2, $3, 'rollback', 7, '2026-01-01T00:00:00Z', $4)")
        .bind(hid).bind(b"stored canonical fixture".as_slice())
        .bind("a".repeat(64)).bind(publisher).execute(pool).await.unwrap();
}

async fn snapshot(pool: &PgPool, hid: Uuid) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT to_jsonb(p) FROM network_policies p WHERE household_id = $1 AND revision = 1",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn before_93(pool: &PgPool) {
    let all = sqlx::migrate!("./migrations");
    let before = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|migration| migration.version < 93)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    before.run(pool).await.unwrap();
}

#[sqlx::test(migrations = false)]
async fn forward_migration_and_account_delete_preserve_every_policy_field(pool: PgPool) {
    before_93(&pool).await;
    let actor = user(&pool).await;
    let hid = household(&pool).await;
    policy(&pool, hid, Some(actor)).await;
    let original = snapshot(&pool, hid).await;
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    assert_eq!(snapshot(&pool, hid).await, original);
    sqlx::query("DELETE FROM dashboard_users WHERE id = $1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(snapshot(&pool, hid).await, original);
    let error =
        sqlx::query("UPDATE network_policies SET published_by = NULL WHERE household_id = $1")
            .bind(hid)
            .execute(&pool)
            .await
            .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some("P0001")
    );
    assert_eq!(snapshot(&pool, hid).await, original);
}

#[sqlx::test(migrations = false)]
async fn forward_migration_never_backfills_legacy_null_attribution(pool: PgPool) {
    before_93(&pool).await;
    let _unrelated_live_user = user(&pool).await;
    let hid = household(&pool).await;
    policy(&pool, hid, None).await;
    let original = snapshot(&pool, hid).await;
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    let recovered = snapshot(&pool, hid).await;
    assert_eq!(recovered, original);
    assert!(recovered["published_by"].is_null());
}

#[sqlx::test]
async fn missing_and_deleted_actors_cannot_pass_future_write_gate(pool: PgPool) {
    let actor = user(&pool).await;
    let hid = household(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM network_households WHERE id = $1 FOR UPDATE")
        .bind(hid)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        live_policy_publisher_on_conn(&mut tx, actor).await.unwrap(),
        Some(actor)
    );
    tx.commit().await.unwrap();
    sqlx::query("DELETE FROM dashboard_users WHERE id = $1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    // A replacement account receives a NEW UUID; it cannot satisfy the old ID.
    let replacement = user(&pool).await;
    assert_ne!(replacement, actor);
    for absent in [actor, Uuid::new_v4()] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM network_households WHERE id = $1 FOR UPDATE")
            .bind(hid)
            .execute(&mut *tx)
            .await
            .unwrap();
        let publisher = live_policy_publisher_on_conn(&mut tx, absent)
            .await
            .unwrap();
        assert!(
            publisher.is_none(),
            "caller MUST deny before any revision write"
        );
        tx.rollback().await.unwrap();
    }
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_policies WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn live_publisher_requires_transaction_even_for_existing_actor(pool: PgPool) {
    let actor = user(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        live_policy_publisher_on_conn(&mut conn, actor).await,
        Err(sqlx::Error::Protocol(_))
    ));
}
