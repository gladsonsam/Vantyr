//! Opt-in real-HTTP contract check of the separately owned frontend source.
//!
//! Requires a throwaway PostgreSQL via DATABASE_URL, Bun, and the external
//! harness file. No fixture/setup endpoint is added to the production router.

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::json;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::process::Command;
use uuid::Uuid;

struct PrivateFixture(PathBuf);

impl Drop for PrivateFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("sessions.json"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

async fn dashboard_cookie(pool: &PgPool, name: &str, role: &str) -> String {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'test-hash', $2) RETURNING id",
    )
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("insert test-owned dashboard user");
    let token = format!("proxy-history-contract-{}", Uuid::new_v4());
    let csrf = Uuid::new_v4().to_string();
    crate::auth::users::db::sessions::dashboard_session_create(
        pool,
        &crate::auth::secrets::sha256_hex_bytes(token.as_bytes()),
        id,
        Utc::now() + ChronoDuration::minutes(10),
        None,
        &csrf,
    )
    .await
    .expect("create production dashboard session");
    format!("session={token}")
}

#[sqlx::test]
#[ignore = "external frontend diagnostic: requires private PG16, Bun and explicit owner/harness paths"]
async fn actual_frontend_proxy_history_http_contract(pool: PgPool) {
    let owner = PathBuf::from(
        std::env::var("VANTYR_PROXY_HISTORY_CONTRACT_OWNER").expect("owner path required"),
    );
    let harness = PathBuf::from(
        std::env::var("VANTYR_PROXY_HISTORY_CONTRACT_HARNESS").expect("harness path required"),
    );
    assert!(
        owner.join("frontend/node_modules").is_dir(),
        "reuse owner frontend dependencies"
    );
    assert!(harness.is_file(), "external harness required");

    let dir =
        std::env::temp_dir().join(format!("vantyr-proxy-history-contract-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .expect("create private fixture directory");
    let fixture = PrivateFixture(dir);
    let cookies = json!({
        "admin": dashboard_cookie(&pool, "history-admin", "admin").await,
        "user": dashboard_cookie(&pool, "history-user", "viewer").await,
        "events": dashboard_cookie(&pool, "history-events", "viewer").await,
    });
    let fixture_path = fixture.0.join("sessions.json");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&fixture_path)
        .expect("create private session fixture");
    serde_json::to_writer(file, &json!({"cookies": cookies}))
        .expect("write private session fixture");
    assert_eq!(
        std::fs::metadata(&fixture_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let state = crate::test_support::app_state(pool);
    let app = Router::new()
        .nest(
            "/api",
            Router::new()
                .merge(super::routes())
                .merge(crate::auth::routes()),
        )
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .merge(super::worker_routes())
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("owned loopback listener");
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    // Abort even if a later assertion panics. Dropping the server future closes
    // its listener; the test runtime cancels remaining connection tasks.
    let server_abort = server.abort_handle();
    struct StopServer(tokio::task::AbortHandle);
    impl Drop for StopServer {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let stop = StopServer(server_abort);
    let mut command = Command::new("bun");
    command
        .current_dir(&owner)
        .arg("run")
        .arg("--tsconfig-override")
        .arg(owner.join("frontend/tsconfig.json"))
        .arg(&harness)
        .arg("--base-url")
        .arg(&base)
        .arg("--fixture")
        .arg(&fixture_path)
        .kill_on_drop(true);
    // output() owns the child; timeout drops it and kill_on_drop terminates it.
    // No blocking subprocess runs on the async test runtime.
    let result = tokio::time::timeout(Duration::from_secs(180), command.output()).await;
    drop(stop);
    let _ = server.await;
    let output = result
        .expect("frontend harness exceeded 180 seconds")
        .expect("start Bun harness");
    // Never emit arbitrary subprocess stderr (it could include an API response).
    // Only the harness's fixed-label success/summary lines may reach test output.
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if line.starts_with("PASS ") || line.starts_with("SUMMARY ") || line.starts_with("FAIL ") {
            println!("{line}");
        }
    }
    assert!(
        output.status.success(),
        "frontend harness failed; inspect its fixed-label FAIL diagnostic"
    );
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line.starts_with("SUMMARY ")),
        "harness must finish its assertions"
    );
}
