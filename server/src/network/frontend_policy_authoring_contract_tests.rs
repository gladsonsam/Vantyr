//! SOURCE ONLY, opt-in actual frontend-module HTTP fixture. Never a callback
//! crypto, browser component, installed trust or dynamic worker application proof.
//! OIDC cookies use the trusted constructor; receipts use real issue/consume.
//! No public fixture route, production bypass, internal policy builder or policy INSERT.
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use axum::{middleware::from_fn_with_state, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{oneshot, Mutex},
    task::JoinHandle,
};
use uuid::Uuid;

use super::policy_delivery_tests::{Http, Worker};
use super::{authz::NetworkGrant, db, enroll_auth, enroll_service};
use crate::auth::{secrets::sha256_hex_bytes as sha, users::db::sessions};

// Pinned external harness: the ended secondary cookie is excluded from live
// discovery in every phase after main; no replacement session is manufactured.
const HARNESS_SHA: &str = "5ed924f0e61d3d68b651983bc3aa97dc6658089e1daef6690134617cff429213";
const LIMIT: u64 = 64 * 1024;

struct PrivateDir(PathBuf);
impl PrivateDir {
    fn remove(&self) -> std::io::Result<()> {
        for name in ["fixture.json", "main.json", "expiry.json"] {
            match std::fs::remove_file(self.0.join(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        match std::fs::remove_dir(&self.0) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}
impl Drop for PrivateDir {
    fn drop(&mut self) {
        // Teardown fallback only; a successful cleanup receipt requires the
        // explicit fallible removal below while ownership remains registered.
        let _ = self.remove();
    }
}
fn private_file(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .expect("create private file")
}
fn bounded_file(path: &Path, private: bool) -> Vec<u8> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .expect("open regular source/output");
    let metadata = file.metadata().unwrap();
    assert!(metadata.is_file() && metadata.len() <= LIMIT);
    if private {
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).unwrap();
    assert!(bytes.len() as u64 <= LIMIT);
    bytes
}
fn keys(value: &Value, expected: &[&str]) {
    let object = value.as_object().expect("object output");
    assert_eq!(object.len(), expected.len());
    assert!(expected.iter().all(|key| object.contains_key(*key)));
}
fn id(value: &Value) -> Uuid {
    let raw = value.as_str().expect("UUID string");
    let id = Uuid::parse_str(raw).expect("UUID output");
    assert!(!id.is_nil() && id.to_string() == raw);
    id
}
fn revision(value: &Value) -> i64 {
    let rev = value.as_i64().expect("integer revision");
    assert!(rev > 0 && rev <= 9_007_199_254_740_991);
    rev
}
fn digest(value: &Value) -> &str {
    let s = value.as_str().expect("digest string");
    assert!(
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    s
}

struct Actor {
    user: Uuid,
    http: Http,
    dashboard: i64,
    person: Uuid,
    device: Uuid,
    origin: Uuid,
}
async fn user(pool: &PgPool, label: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO dashboard_users (username,password_hash,role) VALUES ($1,'fixture-hash','viewer') RETURNING id")
        .bind(format!("frontend-policy-{label}-{}", Uuid::new_v4())).fetch_one(pool).await.unwrap()
}
async fn login(pool: &PgPool, base: &str, user: Uuid, oidc: bool) -> (Http, i64) {
    let token = Uuid::new_v4().to_string();
    let csrf = Uuid::new_v4().to_string();
    let hash = sha(token.as_bytes());
    let expiry = Utc::now() + ChronoDuration::hours(2);
    if oidc {
        sessions::dashboard_oidc_session_create(
            pool,
            &hash,
            user,
            expiry,
            None,
            &csrf,
            "https://oidc.fixture.invalid/",
            &format!("fixture-{user}"),
        )
        .await
        .unwrap();
    } else {
        sessions::dashboard_session_create(pool, &hash, user, expiry, None, &csrf)
            .await
            .unwrap();
    }
    let dashboard =
        sqlx::query_scalar("SELECT id FROM dashboard_sessions WHERE token_sha256_hex=$1")
            .bind(hash)
            .fetch_one(pool)
            .await
            .unwrap();
    (Http::new(base, token, csrf), dashboard)
}
async fn grants(pool: &PgPool, hid: Uuid, actor: Uuid, target: Uuid) {
    let mut conn = pool.acquire().await.unwrap();
    for grant in [NetworkGrant::Admin, NetworkGrant::Enroll] {
        db::insert_grant_on_conn(&mut conn, hid, target, grant, actor)
            .await
            .unwrap();
    }
}
async fn enrolled(pool: &PgPool, base: &str, hid: Uuid, user: Uuid, person: Option<Uuid>) -> Actor {
    let (http, dashboard) = login(pool, base, user, true).await;
    let person = match person {
        Some(person) => person,
        None => {
            let person = db::insert_person(pool, hid, "fixture approver", None, false)
                .await
                .unwrap();
            enroll_service::map_binding(pool, hid, user, person, user)
                .await
                .unwrap();
            person
        }
    };
    // Each login has a separate personal device, so consuming the second login
    // does not replace/conflict with the primary login's live receipt.
    let device = enroll_service::self_register_device(
        pool,
        hid,
        user,
        "fixture computer",
        "computer",
        false,
    )
    .await
    .unwrap();
    db::insert_assignment(pool, hid, person, device, None, "owner", true, None)
        .await
        .unwrap();
    let issued = enroll_service::issue_grant(
        pool,
        hid,
        user,
        Some(dashboard),
        device,
        enroll_auth::PURPOSE_PROXY_SETUP,
        enroll_auth::MAX_GRANT_SECS,
    )
    .await
    .unwrap();
    let receipt = enroll_service::consume_grant(
        pool,
        hid,
        user,
        Some(dashboard),
        issued.grant_id,
        issued.secret,
        enroll_auth::PURPOSE_PROXY_SETUP,
        device,
    )
    .await
    .unwrap();
    Actor {
        user,
        http,
        dashboard,
        person,
        device,
        origin: receipt.session_id,
    }
}
async fn create_gateway(http: &Http, hid: Uuid, label: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({"kind": "dns", "label": label}),
        )
        .await;
    assert_eq!(status, 200, "gateway creation status");
    id(&body["id"])
}
async fn issue_worker_credential(http: &Http, hid: Uuid, gid: Uuid) -> (Uuid, String) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways/{gid}/credentials"),
            json!({"commands": ["read_policy"]}),
        )
        .await;
    assert_eq!(status, 200, "credential issuance status");
    (
        id(&body["credential_id"]),
        body["token"].as_str().expect("private bearer").to_owned(),
    )
}
async fn household(pool: &PgPool, actor: Uuid) -> Uuid {
    let mut conn = pool.acquire().await.unwrap();
    db::insert_household_on_conn(&mut conn, "frontend policy fixture", "UTC", actor)
        .await
        .unwrap()
}

// One process-local slot: no replacement run may discard a previous cleanup.
// A dropped test signals the supervisor. While this Tokio runtime remains alive,
// the supervisor has a bounded cleanup attempt. On timeout its handles/resources
// remain in this slot; drain_cleanup retries without discarding them. Runtime or
// process teardown cannot promise async joins/reaping and is outside this claim.
#[derive(Default)]
struct Resources {
    child: Mutex<Option<Child>>,
    private: std::sync::Mutex<Option<PrivateDir>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CleanupReceipt {
    scenario_ok: bool,
    cancelled: bool,
}
struct CleanupState {
    scenario: JoinHandle<()>,
    server: JoinHandle<()>,
    scenario_joined: bool,
    server_joined: bool,
    scenario_ok: bool,
    cancelled: bool,
    resources: Arc<Resources>,
}
struct CleanupOwner {
    supervisor: JoinHandle<Result<CleanupReceipt, ()>>,
    supervisor_joined: bool,
    receipt: Option<CleanupReceipt>,
    state: Arc<Mutex<CleanupState>>,
}
static CLEANUP: Mutex<Option<CleanupOwner>> = Mutex::const_new(None);
static RUN_LOCK: Mutex<()> = Mutex::const_new(());
const CLEANUP_DEADLINE: Duration = Duration::from_secs(10);

async fn reap_child(resources: &Resources) -> std::io::Result<()> {
    let mut slot = resources.child.lock().await;
    if let Some(child) = slot.as_mut() {
        // Retain Child across every await/error/cancellation; remove ONLY after
        // wait confirms reaping. kill_on_drop is merely a teardown fallback.
        child.start_kill()?;
        child.wait().await?;
        slot.take();
    }
    Ok(())
}
fn remove_private(resources: &Resources) -> std::io::Result<()> {
    let mut slot = resources.private.lock().unwrap();
    if let Some(private) = slot.as_ref() {
        private.remove()?;
        slot.take(); // Release ownership only after explicit removal succeeds.
    }
    Ok(())
}
async fn cleanup(state: &Mutex<CleanupState>) -> Result<CleanupReceipt, ()> {
    let mut state = state.lock().await;
    if !state.scenario_joined {
        state.scenario.abort();
        let result = (&mut state.scenario).await;
        state.scenario_ok = result.is_ok();
        state.scenario_joined = true;
    }
    // Scenario join drops all borrowed pipe handles, before killing/reaping.
    let child_result = reap_child(&state.resources).await;
    if !state.server_joined {
        state.server.abort();
        let _ = (&mut state.server).await;
        state.server_joined = true;
    }
    child_result.map_err(|_| ())?;
    remove_private(&state.resources).map_err(|_| ())?;
    Ok(CleanupReceipt {
        scenario_ok: state.scenario_ok,
        cancelled: state.cancelled,
    })
}
async fn supervise(
    state: Arc<Mutex<CleanupState>>,
    mut cancel: oneshot::Receiver<()>,
) -> Result<CleanupReceipt, ()> {
    {
        let mut state = state.lock().await;
        tokio::select! {
            result = &mut state.scenario => {
                state.scenario_ok = result.is_ok();
                state.scenario_joined = true;
            }
            _ = &mut cancel => { state.cancelled = true; }
            _ = tokio::time::sleep(Duration::from_secs(780)) => { state.cancelled = true; }
        }
    }
    // Err means pending cleanup, NEVER a terminal receipt. The registry still
    // owns every handle and Child; no unbounded detached cleanup task is started.
    tokio::time::timeout(CLEANUP_DEADLINE, cleanup(&state))
        .await
        .map_err(|_| ())?
}
struct CleanupTicket {
    cancel: Option<oneshot::Sender<()>>,
}
impl Drop for CleanupTicket {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}
/// Explicit drain also joins the retained supervisor. Cancelling this function
/// drops mutex guards, never the registered handles; another drain can resume.
async fn drain_cleanup() -> Result<CleanupReceipt, ()> {
    let mut registry = CLEANUP.lock().await;
    let owner = registry.as_mut().ok_or(())?;
    if !owner.supervisor_joined {
        owner.receipt = (&mut owner.supervisor).await.ok().and_then(Result::ok);
        owner.supervisor_joined = true;
    }
    let receipt = tokio::time::timeout(CLEANUP_DEADLINE, cleanup(&owner.state))
        .await
        .map_err(|_| ())??;
    owner.receipt = Some(receipt);
    registry.take(); // all tasks joined and the child reaped before freeing slot
    Ok(receipt)
}

struct FirstTerminal {
    id: Uuid,
    row: Value,
    ledger: Vec<Value>,
    head: Value,
    history: Vec<(i64, Vec<u8>, String)>,
}
struct Checkpoints<'a> {
    pool: &'a PgPool,
    hid: Uuid,
    actor: &'a Actor,
}
async fn checkpoint(
    label: &str,
    approval: Uuid,
    context: &Checkpoints<'_>,
    first: &mut Option<FirstTerminal>,
) {
    let rows = ledger(context.pool, context.hid).await;
    let row = rows
        .iter()
        .find(|row| row["id"] == json!(approval))
        .expect("checkpoint ledger row");
    assert_eq!(row["household_id"], json!(context.hid));
    assert_eq!(row["actor_dashboard_user_id"], json!(context.actor.user));
    assert_eq!(row["dashboard_session_id"], json!(context.actor.dashboard));
    assert_eq!(row["origin_session_id"], json!(context.actor.origin));
    assert_eq!(row["approver_person_id"], json!(context.actor.person));
    assert_eq!(row["origin_device_id"], json!(context.actor.device));
    assert_eq!(row["revoked_by"], json!(context.actor.user));
    DateTime::parse_from_rfc3339(
        row["revoked_at"]
            .as_str()
            .expect("first terminal timestamp"),
    )
    .unwrap();
    let (status, head) = context
        .actor
        .http
        .get(&format!(
            "/api/network/households/{}/policies/current",
            context.hid
        ))
        .await;
    assert_eq!(status, 200);
    revision(&head["policy"]["revision"]);
    assert!(head["policy"]["policy"]["exceptions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| id(&e["id"]) != approval));
    let history = history(context.pool, context.hid).await;
    match label {
        "first-revoke" => {
            assert!(first.is_none());
            *first = Some(FirstTerminal {
                id: approval,
                row: row.clone(),
                ledger: rows,
                head,
                history,
            });
        }
        "repeated-revoke" => {
            let first = first.as_ref().expect("first checkpoint required");
            assert_eq!(approval, first.id);
            assert_eq!(*row, first.row, "first terminal ledger row changed");
            assert_eq!(
                rows, first.ledger,
                "household ledger changed across repeated revoke"
            );
            assert_eq!(head, first.head);
            assert_eq!(history, first.history);
        }
        _ => panic!("invalid checkpoint order"),
    }
}
/// A bounded streaming reader is needed because Bun pauses for ACK before exit.
/// Checkpoint lines are consumed privately and never become printable output.
async fn phase_stdout(
    stdout: ChildStdout,
    mut stdin: ChildStdin,
    context: Option<Checkpoints<'_>>,
) -> (Vec<u8>, Option<FirstTerminal>) {
    let mut stdout = tokio::io::BufReader::new(stdout);
    let mut output = Vec::new();
    let mut line = Vec::new();
    let mut total = 0_u64;
    let mut markers = 0;
    let mut first = None;
    loop {
        let mut byte = [0];
        if stdout.read(&mut byte).await.unwrap() == 0 {
            break;
        }
        total += 1;
        assert!(
            total <= LIMIT && line.len() < 512,
            "bounded stdout line/total"
        );
        line.push(byte[0]);
        if byte[0] != b'\n' {
            continue;
        }
        if line.starts_with(b"CHECKPOINT ") {
            let context = context.as_ref().expect("checkpoints main only");
            let label = match markers {
                0 => "first-revoke",
                1 => "repeated-revoke",
                _ => panic!("extra checkpoint"),
            };
            let text = std::str::from_utf8(&line).expect("checkpoint ASCII");
            let prefix = format!("CHECKPOINT {label} ");
            let raw = text
                .strip_prefix(prefix.as_str())
                .and_then(|s| s.strip_suffix('\n'))
                .expect("ordered checkpoint marker");
            let approval = id(&Value::String(raw.to_owned()));
            tokio::time::timeout(Duration::from_secs(5), async {
                checkpoint(label, approval, context, &mut first).await;
                stdin
                    .write_all(format!("ACK {label}\n").as_bytes())
                    .await
                    .unwrap();
                stdin.flush().await.unwrap();
            })
            .await
            .expect("checkpoint SQL/ACK deadline");
            markers += 1;
        } else {
            output.extend_from_slice(&line);
        }
        line.clear();
    }
    assert!(line.is_empty(), "stdout must end on newline");
    assert_eq!(markers, if context.is_some() { 2 } else { 0 });
    (output, first)
}

/// Child itself lives in resources, never in this cancellable scenario future.
async fn phase(
    owner: &Path,
    harness: &Path,
    base: &str,
    fixture: &Path,
    name: &str,
    out: Option<&Path>,
    resources: &Resources,
    context: Option<Checkpoints<'_>>,
) -> Option<FirstTerminal> {
    assert_eq!(sha(&bounded_file(harness, false)), HARNESS_SHA);
    assert_eq!(context.is_some(), name == "main");
    let mut command = Command::new("bun");
    command
        .current_dir(owner)
        .arg("run")
        .arg("--tsconfig-override")
        .arg(owner.join("frontend/tsconfig.json"))
        .arg(harness)
        .arg("--base-url")
        .arg(base)
        .arg("--fixture")
        .arg(fixture)
        .arg("--phase")
        .arg(name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(out) = out {
        drop(private_file(out));
        command.arg("--out").arg(out);
    }
    let mut slot = resources.child.lock().await;
    assert!(slot.is_none(), "one active child");
    // No await between spawning and registration; cancellation cannot lose Child.
    *slot = Some(command.spawn().expect("start bounded Bun child"));
    let child = slot.as_mut().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stdin = child.stdin.take().unwrap();
    let mut stderr = child.stderr.take().unwrap().take(LIMIT + 1);
    let result = tokio::time::timeout(Duration::from_secs(180), async {
        let mut stderr_bytes = Vec::new();
        let (output, error_read, status) = tokio::join!(
            phase_stdout(stdout, stdin, context),
            stderr.read_to_end(&mut stderr_bytes),
            child.wait()
        );
        (output, error_read, status, stderr_bytes)
    })
    .await;
    // On timeout Child remains registered. Supervisor cleanup kills/reaps it
    // after joining the failed scenario. No consumption of Child on error.
    let ((stdout, first), error_read, status, stderr) = result.expect("Bun phase timeout");
    error_read.unwrap();
    let status = status.expect("wait for Bun child");
    slot.take(); // wait completed, Child is reaped even for nonzero exit
    drop(slot);
    assert!(stderr.len() as u64 <= LIMIT);
    assert!(status.success(), "FAIL frontend policy phase");
    let source = String::from_utf8(bounded_file(harness, false)).unwrap();
    let (start, end) = match name {
        "main" => (
            source.find("if (cfg.phase === \"main\")").unwrap(),
            source
                .find("} else if (cfg.phase === \"origin-ended\")")
                .unwrap(),
        ),
        "origin-ended" => (
            source
                .find("} else if (cfg.phase === \"origin-ended\")")
                .unwrap(),
            source
                .find("} else if (cfg.phase === \"expiry-create\")")
                .unwrap(),
        ),
        "expiry-create" => (
            source
                .find("} else if (cfg.phase === \"expiry-create\")")
                .unwrap(),
            source.find("// ── Phase expired:").unwrap(),
        ),
        "expired" => (
            source.find("// ── Phase expired:").unwrap(),
            source.rfind("} catch (error)").unwrap(),
        ),
        _ => unreachable!(),
    };
    let mut expected: Vec<&str> = source[start..end]
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("await step(\"")
                .and_then(|s| s.split_once("\", async").map(|(label, _)| label))
        })
        .collect();
    expected.insert(0, "session discovery for every live actor");
    if name == "origin-ended" {
        expected.insert(
            1,
            "the ended dashboard origin's own session is refused (401)",
        );
    }
    let stdout = String::from_utf8(stdout)
        .map_err(|_| ())
        .expect("fixed UTF8 output");
    let lines: Vec<&str> = stdout.lines().collect();
    let passes: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.strip_prefix("PASS "))
        .collect();
    assert!(
        !expected.is_empty() && passes == expected,
        "FAIL phase assertion inventory"
    );
    let summary = format!(
        "SUMMARY phase={name} passed={} failed=0 http_calls=",
        expected.len()
    );
    let summaries: Vec<_> = lines
        .iter()
        .filter(|line| line.starts_with("SUMMARY "))
        .collect();
    assert_eq!(summaries.len(), 1);
    let calls = summaries[0]
        .strip_prefix(&summary)
        .expect("exact phase summary");
    assert!(calls.parse::<u32>().unwrap() > 0);
    for line in &lines {
        assert!(
            line.starts_with("PASS ")
                || line.starts_with("SUMMARY ")
                || (out.is_some()
                    && matches!(
                        *line,
                        "OUTPUT wrote the nonsecret ids for origin-ended"
                            | "OUTPUT wrote the nonsecret ids for expired"
                    ))
        );
    }
    // Never print arbitrary child strings, even those beginning with PASS.
    println!("PASS frontend policy phase {name}");
    println!("SUMMARY phase={name} passed={} failed=0", expected.len());
    assert_eq!(sha(&bounded_file(harness, false)), HARNESS_SHA);
    first
}

async fn stored(pool: &PgPool, hid: Uuid, rev: i64, expected_sha: &str) -> Vec<u8> {
    let (bytes, checksum): (Vec<u8>, String) = sqlx::query_as(
        "SELECT body,body_sha256 FROM network_policies WHERE household_id=$1 AND revision=$2",
    )
    .bind(hid)
    .bind(rev)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(checksum == expected_sha && sha(&bytes) == checksum);
    bytes
}
async fn ledger(pool: &PgPool, hid: Uuid) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM network_policy_approvals a WHERE household_id=$1 ORDER BY id",
    )
    .bind(hid)
    .fetch_all(pool)
    .await
    .unwrap()
}
async fn history(pool: &PgPool, hid: Uuid) -> Vec<(i64, Vec<u8>, String)> {
    sqlx::query_as("SELECT revision,body,body_sha256 FROM network_policies WHERE household_id=$1 ORDER BY revision")
        .bind(hid).fetch_all(pool).await.unwrap()
}
async fn preserve_history(pool: &PgPool, hid: Uuid, before: &[(i64, Vec<u8>, String)]) {
    let after = history(pool, hid).await;
    assert!(
        before.iter().all(|row| after.contains(row)),
        "immutable history changed"
    );
    for (_, bytes, _) in after {
        let policy: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(policy["exceptions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["revoked_at"].is_null()));
    }
}
fn owned_approval<'a>(rows: &'a [Value], approval: Uuid, actor: &Actor, hid: Uuid) -> &'a Value {
    let row = rows
        .iter()
        .find(|r| r["id"] == json!(approval))
        .expect("owned ledger id");
    assert_eq!(row["household_id"], json!(hid));
    assert_eq!(row["actor_dashboard_user_id"], json!(actor.user));
    assert_eq!(row["dashboard_session_id"], json!(actor.dashboard));
    assert_eq!(row["origin_session_id"], json!(actor.origin));
    assert_eq!(row["approver_person_id"], json!(actor.person));
    assert_eq!(row["origin_device_id"], json!(actor.device));
    assert!(row["revoked_at"].is_null());
    row
}

async fn scenario(
    pool: PgPool,
    base: String,
    owner: PathBuf,
    harness: PathBuf,
    resources: Arc<Resources>,
) {
    let primary_id = user(&pool, "primary").await;
    let hid = household(&pool, primary_id).await;
    grants(&pool, hid, primary_id, primary_id).await;
    let primary = enrolled(&pool, &base, hid, primary_id, None).await;
    let secondary_id = user(&pool, "secondary").await;
    grants(&pool, hid, primary_id, secondary_id).await;
    let secondary = enrolled(&pool, &base, hid, secondary_id, None).await;
    let other = enrolled(&pool, &base, hid, primary_id, Some(primary.person)).await;
    let removed_id = user(&pool, "removed").await;
    grants(&pool, hid, primary_id, removed_id).await;
    let removed = enrolled(&pool, &base, hid, removed_id, None).await;
    assert!(
        super::service::revoke_grant(&pool, hid, primary_id, removed_id, NetworkGrant::Admin)
            .await
            .unwrap()
    );
    let local_id = user(&pool, "local").await;
    grants(&pool, hid, primary_id, local_id).await;
    let (local, _) = login(&pool, &base, local_id, false).await;
    let viewer_id = user(&pool, "viewer").await;
    let (viewer, _) = login(&pool, &base, viewer_id, false).await;
    let foreign_id = user(&pool, "foreign").await;
    let foreign_hid = household(&pool, foreign_id).await;
    grants(&pool, foreign_hid, foreign_id, foreign_id).await;
    let foreign = enrolled(&pool, &base, foreign_hid, foreign_id, None).await;
    let http = &primary.http;
    assert_eq!(http.contract_base_url(), base);
    let gateway = create_gateway(http, hid, "managed pin").await;
    let old_gateway = create_gateway(http, hid, "reference worker pin").await;
    assert_ne!(gateway, old_gateway);
    let (credential, bearer) = issue_worker_credential(http, hid, old_gateway).await;
    let worker = Worker::new(&base, bearer);
    let (status, saved) = http.post(&format!("/api/network/households/{hid}/policies"), json!({
        "baseline": [], "device_profiles": {"restricted": []}, "person_rules": {}, "exceptions": [],
        "default_effect": "deny", "timezone": "UTC", "stale_after_secs": 3600, "event_retention_secs": 86400,
        "device_profile_assignments": {"by_device": {(primary.device.to_string()): "restricted", (secondary.device.to_string()): "restricted"}, "fallback_profile": "restricted"}
    })).await;
    assert_eq!(status, 200);
    let initial = revision(&saved["revision"]);
    stored(&pool, hid, initial, digest(&saved["body_sha256"])).await;
    let desired_path =
        format!("/api/network/households/{hid}/gateways/{old_gateway}/desired-policy");
    assert_eq!(
        http.put(
            &format!("/api/network/households/{hid}/gateways/{gateway}/desired-policy"),
            json!({"revision": initial})
        )
        .await
        .0,
        200
    );
    let mut fixture = json!({
        "schema_version": 1, "household_id": hid, "person_id": primary.person, "device_id": primary.device,
        "gateway_id": gateway, "old_pin_gateway_id": old_gateway, "origin_session_id": primary.origin,
        "second_origin_session_id": secondary.origin, "other_login_origin_session_id": other.origin,
        "foreign_origin_session_id": foreign.origin, "grant_removed_origin_session_id": removed.origin,
        "initial_managed_revision": initial
    });
    let dir = std::env::temp_dir().join(format!("vantyr-policy-authoring-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let fixture_path = dir.join("fixture.json");
    *resources.private.lock().unwrap() = Some(PrivateDir(dir.clone()));
    let actors = [
        ("oidc_admin", http),
        ("oidc_admin_2", &secondary.http),
        ("oidc_admin_other_login", &other.http),
        ("grant_removed_admin", &removed.http),
        ("local_admin", &local),
        ("viewer", &viewer),
        ("foreign_oidc_admin", &foreign.http),
    ];
    Http::write_contract_fixture(private_file(&fixture_path), fixture.clone(), &actors);
    let main_path = dir.join("main.json");
    let first_terminal = phase(
        &owner,
        &harness,
        &base,
        &fixture_path,
        "main",
        Some(&main_path),
        &resources,
        Some(Checkpoints {
            pool: &pool,
            hid,
            actor: &primary,
        }),
    )
    .await
    .expect("both main checkpoints");
    let main: Value = serde_json::from_slice(&bounded_file(&main_path, true)).unwrap();
    keys(
        &main,
        &[
            "schema_version",
            "usable_approval_id",
            "unavailable_approval_ids",
            "reference_revision",
            "reference_body_sha256",
            "old_pin_desired",
        ],
    );
    assert_eq!(main["schema_version"], 1);
    let b = id(&main["usable_approval_id"]);
    let unavailable = main["unavailable_approval_ids"].as_array().unwrap();
    assert_eq!(unavailable.len(), 2);
    let c = id(&unavailable[0]);
    let d = id(&unavailable[1]);
    assert!(b != c && b != d && c != d);
    let reference = revision(&main["reference_revision"]);
    let reference_bytes = stored(
        &pool,
        hid,
        reference,
        digest(&main["reference_body_sha256"]),
    )
    .await;
    let policy: Value = serde_json::from_slice(&reference_bytes).unwrap();
    let ids: Vec<Uuid> = policy["exceptions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| id(&e["id"]))
        .collect();
    assert_eq!(ids, vec![b, c, d]);
    let before_ledger = ledger(&pool, hid).await;
    owned_approval(&before_ledger, b, &primary, hid);
    for approval in [c, d] {
        let row = owned_approval(&before_ledger, approval, &secondary, hid);
        assert!(
            DateTime::parse_from_rfc3339(row["hard_expires_at"].as_str().unwrap()).unwrap()
                > Utc::now()
        );
    }
    // Captured while Bun was paused BEFORE its first repeat, checked immediately
    // AFTER that exact repeat. Later C/D creation must also leave A unchanged.
    let a = first_terminal.id;
    let terminal: Vec<_> = before_ledger
        .iter()
        .filter(|r| !r["revoked_at"].is_null())
        .collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(*terminal[0], first_terminal.row);
    let desired = http.get(&desired_path).await;
    assert_eq!(desired.0, 200);
    let recorded: Value = serde_json::from_str(main["old_pin_desired"].as_str().unwrap()).unwrap();
    keys(&recorded, &["desired"]);
    assert_eq!(recorded, desired.1);
    assert_eq!(desired.1["desired"]["revision"], reference);
    assert_eq!(desired.1["desired"]["gateway_id"], json!(old_gateway));
    let worker_body = json!({"audience": super::gateway_auth::AUDIENCE, "command": super::gateway_auth::COMMAND_READ_POLICY,
        "household_id": hid, "gateway_id": old_gateway, "kind": "dns"});
    let delivered = worker.read(worker_body.clone()).await;
    assert_eq!(delivered.0, 200);
    assert_eq!(delivered.1["policy"], policy);
    assert_eq!(delivered.1["body_sha256"], main["reference_body_sha256"]);
    let usage: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_used_at FROM network_gateway_credentials WHERE id=$1")
            .bind(credential)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(usage.is_some());
    let retained = history(&pool, hid).await;
    secondary.http.contract_end_dashboard_origin(&pool).await;
    assert_eq!(secondary.http.get("/api/me").await.0, 401);
    assert_eq!(http.get("/api/me").await.0, 200);
    assert_eq!(worker.read(worker_body).await.0, 409);
    let credential_state: (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT last_used_at,revoked_at FROM network_gateway_credentials WHERE id=$1",
    )
    .bind(credential)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(credential_state, (usage, None));
    assert_eq!(http.get(&desired_path).await, desired);
    assert_eq!(
        http.get(&format!(
            "/api/network/households/{hid}/policies/{reference}"
        ))
        .await
        .0,
        200
    );
    assert_eq!(ledger(&pool, hid).await, before_ledger);
    preserve_history(&pool, hid, &retained).await;
    for (key, value) in main.as_object().unwrap() {
        fixture[key] = value.clone();
    }
    std::fs::remove_file(&fixture_path).unwrap();
    Http::write_contract_fixture(private_file(&fixture_path), fixture.clone(), &actors);
    let _ = phase(
        &owner,
        &harness,
        &base,
        &fixture_path,
        "origin-ended",
        None,
        &resources,
        None,
    )
    .await;
    preserve_history(&pool, hid, &retained).await;
    assert_eq!(ledger(&pool, hid).await, before_ledger);
    let expiry_path = dir.join("expiry.json");
    let _ = phase(
        &owner,
        &harness,
        &base,
        &fixture_path,
        "expiry-create",
        Some(&expiry_path),
        &resources,
        None,
    )
    .await;
    let expiry: Value = serde_json::from_slice(&bounded_file(&expiry_path, true)).unwrap();
    keys(
        &expiry,
        &[
            "schema_version",
            "expiry_approval_id",
            "expiry_revision",
            "expiry_body_sha256",
        ],
    );
    assert_eq!(expiry["schema_version"], 1);
    let e = id(&expiry["expiry_approval_id"]);
    assert!(![a, b, c, d].contains(&e));
    let expiry_rev = revision(&expiry["expiry_revision"]);
    stored(
        &pool,
        hid,
        expiry_rev,
        digest(&expiry["expiry_body_sha256"]),
    )
    .await;
    let expiry_ledger = ledger(&pool, hid).await;
    let e_row = owned_approval(&expiry_ledger, e, &primary, hid);
    let expires = DateTime::parse_from_rfc3339(e_row["hard_expires_at"].as_str().unwrap()).unwrap();
    let (server_now, hard_expiry): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT clock_timestamp(),hard_expires_at FROM network_policy_approvals WHERE household_id=$1 AND id=$2")
        .bind(hid).bind(e).fetch_one(&pool).await.unwrap();
    assert_eq!(hard_expiry, expires.with_timezone(&Utc));
    let remaining = (hard_expiry - server_now).to_std().unwrap_or_default();
    assert!(remaining <= Duration::from_secs(3));
    let expiry_history = history(&pool, hid).await;
    tokio::time::timeout(
        Duration::from_secs(4),
        tokio::time::sleep(remaining + Duration::from_millis(50)),
    )
    .await
    .unwrap();
    let expired: bool = sqlx::query_scalar("SELECT hard_expires_at <= clock_timestamp() FROM network_policy_approvals WHERE household_id=$1 AND id=$2")
        .bind(hid).bind(e).fetch_one(&pool).await.unwrap();
    assert!(expired);
    for (key, value) in expiry.as_object().unwrap() {
        fixture[key] = value.clone();
    }
    std::fs::remove_file(&fixture_path).unwrap();
    Http::write_contract_fixture(private_file(&fixture_path), fixture, &actors);
    let _ = phase(
        &owner,
        &harness,
        &base,
        &fixture_path,
        "expired",
        None,
        &resources,
        None,
    )
    .await;
    preserve_history(&pool, hid, &expiry_history).await;
    assert_eq!(ledger(&pool, hid).await, expiry_ledger);
    assert_eq!(http.get(&desired_path).await, desired);
}

#[sqlx::test]
#[ignore = "source-only external harness: requires separately authorized private PG, Bun, explicit owner/harness paths"]
async fn actual_frontend_policy_authoring_http_contract(pool: PgPool) {
    let _exclusive = RUN_LOCK.lock().await;
    let owner = PathBuf::from(
        std::env::var("VANTYR_POLICY_AUTHORING_CONTRACT_OWNER").expect("explicit owner path"),
    );
    let harness = PathBuf::from(
        std::env::var("VANTYR_POLICY_AUTHORING_CONTRACT_HARNESS").expect("explicit harness path"),
    );
    assert!(owner.is_absolute() && harness.is_absolute());
    assert!(owner.join("frontend/node_modules").is_dir());
    assert_eq!(sha(&bounded_file(&harness, false)), HARNESS_SHA);
    // Acquire capacity before starting anything. An earlier cancelled run must
    // be explicitly drained, never replaced or detached by this run.
    let mut registry = CLEANUP.lock().await;
    assert!(registry.is_none(), "drain previous contract cleanup first");
    let state = crate::test_support::app_state(pool.clone());
    let api = Router::new()
        .merge(super::routes())
        .merge(crate::auth::routes())
        .layer(from_fn_with_state(state.clone(), crate::auth::require_auth));
    let app = Router::new()
        .nest("/api", api)
        .merge(super::worker_routes())
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let resources = Arc::new(Resources::default());
    let scenario = tokio::spawn(scenario(pool, base, owner, harness, resources.clone()));
    let state = Arc::new(Mutex::new(CleanupState {
        scenario,
        server,
        scenario_joined: false,
        server_joined: false,
        scenario_ok: false,
        cancelled: false,
        resources,
    }));
    let (cancel, cancelled) = oneshot::channel();
    let mut ticket = CleanupTicket {
        cancel: Some(cancel),
    };
    let supervisor = tokio::spawn(supervise(state.clone(), cancelled));
    *registry = Some(CleanupOwner {
        supervisor,
        supervisor_joined: false,
        receipt: None,
        state,
    });
    drop(registry);
    let receipt = drain_cleanup()
        .await
        .expect("cleanup pending; retained registry requires explicit drain");
    ticket.cancel.take();
    assert_eq!(
        receipt,
        CleanupReceipt {
            scenario_ok: true,
            cancelled: false
        }
    );
    println!("SUMMARY frontend_policy_authoring phases=4 failed=0");
}

// Source-authored ownership regressions. None have been compiled or run.
// The synthetic cases use no socket/DB. Only the explicitly ignored Bun case
// launches a process, independently of the four-phase integration inventory.
mod ownership_cases {
    use super::*;

    #[derive(Clone, Copy)]
    enum Scenario {
        Complete,
        Panic,
        BorrowBun,
        BorrowBunTimeout,
    }
    async fn install(
        kind: Scenario,
    ) -> (
        CleanupTicket,
        oneshot::Receiver<()>,
        Arc<Resources>,
        Arc<Mutex<CleanupState>>,
    ) {
        let mut registry = CLEANUP.lock().await;
        assert!(registry.is_none());
        let resources = Arc::new(Resources::default());
        if matches!(kind, Scenario::BorrowBun | Scenario::BorrowBunTimeout) {
            let mut command = Command::new("bun");
            command
                .arg("-e")
                .arg("await Bun.sleep(60_000)")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            *resources.child.try_lock().unwrap() =
                Some(command.spawn().expect("explicit Bun ownership case"));
        }
        let (started, ready) = oneshot::channel();
        let scenario_resources = resources.clone();
        let scenario = tokio::spawn(async move {
            match kind {
                Scenario::Complete => {
                    let _ = started.send(());
                }
                Scenario::Panic => {
                    let _ = started.send(());
                    panic!("fixed synthetic scenario failure");
                }
                Scenario::BorrowBun | Scenario::BorrowBunTimeout => {
                    let mut child = scenario_resources.child.lock().await;
                    let child = child.as_mut().unwrap();
                    let _ = started.send(());
                    if matches!(kind, Scenario::BorrowBunTimeout) {
                        tokio::time::timeout(Duration::from_millis(1), child.wait())
                            .await
                            .expect("fixed synthetic phase deadline")
                            .unwrap();
                    } else {
                        let _ = child.wait().await;
                    }
                }
            }
        });
        let server = tokio::spawn(std::future::pending::<()>());
        let state = Arc::new(Mutex::new(CleanupState {
            scenario,
            server,
            scenario_joined: false,
            server_joined: false,
            scenario_ok: false,
            cancelled: false,
            resources: resources.clone(),
        }));
        let (cancel, cancelled) = oneshot::channel();
        let supervisor = tokio::spawn(supervise(state.clone(), cancelled));
        *registry = Some(CleanupOwner {
            supervisor,
            supervisor_joined: false,
            receipt: None,
            state: state.clone(),
        });
        (
            CleanupTicket {
                cancel: Some(cancel),
            },
            ready,
            resources,
            state,
        )
    }

    #[test]
    fn artifact_removal_failure_retains_ownership_until_successful_retry() {
        let dir = std::env::temp_dir().join(format!("vantyr-policy-cleanup-{}", Uuid::new_v4()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let resources = Resources::default();
        *resources.private.lock().unwrap() = Some(PrivateDir(dir.clone()));
        let blocker = dir.join("unexpected-entry");
        std::fs::create_dir(&blocker).unwrap();
        assert!(remove_private(&resources).is_err());
        assert!(resources.private.lock().unwrap().is_some());
        std::fs::remove_dir(blocker).unwrap();
        remove_private(&resources).unwrap();
        assert!(resources.private.lock().unwrap().is_none());
        assert!(!dir.exists());
        // Already absent artifacts are a completed cleanup, including retries.
        *resources.private.lock().unwrap() = Some(PrivateDir(dir));
        remove_private(&resources).unwrap();
        assert!(resources.private.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn normal_cleanup_retains_receipt_until_explicit_drain() {
        let _exclusive = RUN_LOCK.lock().await;
        let (mut ticket, ready, resources, state) = install(Scenario::Complete).await;
        tokio::time::timeout(Duration::from_secs(5), ready)
            .await
            .unwrap()
            .unwrap();
        let completed = {
            let mut registry = CLEANUP.lock().await;
            let owner = registry.as_mut().unwrap();
            let receipt = (&mut owner.supervisor).await.unwrap().unwrap();
            owner.supervisor_joined = true;
            owner.receipt = Some(receipt);
            receipt
        };
        assert_eq!(
            CLEANUP.lock().await.as_ref().unwrap().receipt,
            Some(completed)
        );
        let receipt = drain_cleanup().await.unwrap();
        ticket.cancel.take();
        assert_eq!(receipt, completed);
        assert_eq!(
            receipt,
            CleanupReceipt {
                scenario_ok: true,
                cancelled: false
            }
        );
        let state = state.lock().await;
        assert!(state.scenario_joined && state.server_joined);
        assert!(resources.child.lock().await.is_none());
        assert!(CLEANUP.lock().await.is_none());
    }

    #[tokio::test]
    async fn scenario_error_still_joins_all_owned_tasks() {
        let _exclusive = RUN_LOCK.lock().await;
        let (mut ticket, ready, resources, state) = install(Scenario::Panic).await;
        tokio::time::timeout(Duration::from_secs(5), ready)
            .await
            .unwrap()
            .unwrap();
        let receipt = drain_cleanup().await.unwrap();
        ticket.cancel.take();
        assert_eq!(
            receipt,
            CleanupReceipt {
                scenario_ok: false,
                cancelled: false
            }
        );
        let state = state.lock().await;
        assert!(state.scenario_joined && state.server_joined);
        assert!(resources.child.lock().await.is_none());
    }

    #[tokio::test]
    async fn cleanup_timeout_keeps_handles_for_later_drain() {
        let _exclusive = RUN_LOCK.lock().await;
        let mut registry = CLEANUP.lock().await;
        assert!(registry.is_none());
        let resources = Arc::new(Resources::default());
        let state = Arc::new(Mutex::new(CleanupState {
            scenario: tokio::spawn(std::future::pending::<()>()),
            server: tokio::spawn(std::future::pending::<()>()),
            scenario_joined: false,
            server_joined: false,
            scenario_ok: false,
            cancelled: true,
            resources,
        }));
        // Model a completed supervisor's bounded attempt reporting pending,
        // then cancel an actual cleanup future while it cannot acquire state.
        *registry = Some(CleanupOwner {
            supervisor: tokio::spawn(async { Err(()) }),
            supervisor_joined: false,
            receipt: None,
            state: state.clone(),
        });
        drop(registry);
        let hold = state.lock().await;
        assert!(
            tokio::time::timeout(Duration::from_millis(1), drain_cleanup())
                .await
                .is_err()
        );
        assert!(CLEANUP.lock().await.is_some());
        assert!(!hold.scenario_joined && !hold.server_joined);
        drop(hold);
        let receipt = drain_cleanup().await.unwrap();
        assert_eq!(
            receipt,
            CleanupReceipt {
                scenario_ok: false,
                cancelled: true
            }
        );
        assert!(CLEANUP.lock().await.is_none());
    }

    #[tokio::test]
    #[ignore = "source-only ownership seam: needs separately authorized Bun process execution"]
    async fn phase_timeout_retains_bun_for_supervisor_reap() {
        let _exclusive = RUN_LOCK.lock().await;
        let (mut ticket, ready, resources, state) = install(Scenario::BorrowBunTimeout).await;
        tokio::time::timeout(Duration::from_secs(5), ready)
            .await
            .unwrap()
            .unwrap();
        let receipt = drain_cleanup().await.unwrap();
        ticket.cancel.take();
        assert_eq!(
            receipt,
            CleanupReceipt {
                scenario_ok: false,
                cancelled: false
            }
        );
        let state = state.lock().await;
        assert!(state.scenario_joined && state.server_joined);
        assert!(resources.child.lock().await.is_none());
        assert!(CLEANUP.lock().await.is_none());
    }

    #[tokio::test]
    #[ignore = "source-only ownership seam: needs separately authorized Bun process execution"]
    async fn caller_cancellation_during_bun_wait_retains_child_until_reaped() {
        let _exclusive = RUN_LOCK.lock().await;
        let (ticket, ready, resources, state) = install(Scenario::BorrowBun).await;
        tokio::time::timeout(Duration::from_secs(5), ready)
            .await
            .unwrap()
            .unwrap();
        let (entered, waiting) = oneshot::channel();
        let caller = tokio::spawn(async move {
            let _ticket = ticket;
            let _ = entered.send(());
            // This wait borrows the registered supervisor; aborting it must
            // retain that handle and signal cancellation through ticket Drop.
            let _ = drain_cleanup().await;
        });
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        let receipt = drain_cleanup().await.unwrap();
        assert_eq!(
            receipt,
            CleanupReceipt {
                scenario_ok: false,
                cancelled: true
            }
        );
        let state = state.lock().await;
        assert!(state.scenario_joined && state.server_joined);
        assert!(resources.child.lock().await.is_none());
        assert!(CLEANUP.lock().await.is_none());
    }
}
