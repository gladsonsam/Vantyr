//! Actual login/callback provenance through production public routes and middleware.
//! Owned loopback IdP signs tokens with maintained openidconnect HS256 helpers;
//! the production confidential-client verifier remains enabled. No seeded OIDC
//! persistence substitutes for the callback. Tests require a proxy-free child
//! environment, use bounded owned listeners, and exercise no external provider.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use openidconnect::core::{CoreHmacKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm};
use openidconnect::{
    Audience, EmptyAdditionalClaims, IssuerUrl, Nonce, StandardClaims, SubjectIdentifier,
};
use reqwest::{Client, RequestBuilder, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use url::Url;
use uuid::Uuid;

use crate::auth::oidc::OidcConfig;
use crate::auth::users::db::{identities, sessions};
use crate::http::AuthUser;

const CLIENT_ID: &str = "callback-origin-test-client";
const SUBJECT: &str = "validated-callback-subject";
const CALLBACK: &str = "/api/auth/oidc/callback";
const RETURN_TO: &str = "/callback-origin-test-return";

struct OwnedServer {
    task: JoinHandle<()>,
    shutdown: Option<oneshot::Sender<()>>,
}

impl Drop for OwnedServer {
    fn drop(&mut self) {
        // Panic/deadline fallback. Explicit normal shutdown below additionally
        // lets axum drain owned connection tasks within a fixed deadline.
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.task.abort();
    }
}

impl OwnedServer {
    async fn shutdown(mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        match tokio::time::timeout(Duration::from_secs(3), &mut self.task).await {
            Ok(joined) => assert!(joined.is_ok(), "owned HTTP server task failed"),
            Err(_) => {
                self.task.abort();
                let _ = tokio::time::timeout(Duration::from_secs(1), &mut self.task).await;
                panic!("owned HTTP server failed bounded graceful shutdown");
            }
        }
    }
}

fn serve(listener: TcpListener, router: Router) -> OwnedServer {
    let (shutdown, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        // All listeners are created by this fixture and bound to 127.0.0.1:0.
        let result = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .await;
        assert!(result.is_ok(), "owned loopback listener failed");
    });
    OwnedServer {
        task,
        shutdown: Some(shutdown),
    }
}

struct MockIdp {
    issuer: String,
    callback_url: String,
    client_secret: String,
    // Test-issued authorization codes are one-use entries, not ID-token parsing.
    tokens_by_code: Mutex<BTreeMap<String, String>>,
    discoveries: AtomicUsize,
    jwks_reads: AtomicUsize,
    token_responses: AtomicUsize,
}

async fn discovery(State(idp): State<Arc<MockIdp>>) -> Json<Value> {
    idp.discoveries.fetch_add(1, Ordering::SeqCst);
    Json(json!({
        "issuer": idp.issuer,
        "authorization_endpoint": format!("{}authorize", idp.issuer),
        "token_endpoint": format!("{}token", idp.issuer),
        "jwks_uri": format!("{}jwks", idp.issuer),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["HS256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic"],
        "grant_types_supported": ["authorization_code"],
        "scopes_supported": ["openid", "profile"]
    }))
}

async fn jwks(State(idp): State<Arc<MockIdp>>) -> Json<Value> {
    idp.jwks_reads.fetch_add(1, Ordering::SeqCst);
    // Never publish the shared signing secret as a JWKS entry. The maintained
    // confidential-client verifier obtains its HMAC key from ClientSecret.
    Json(json!({"keys": []}))
}

#[derive(Deserialize)]
struct CodeExchange {
    code: String,
    grant_type: String,
    redirect_uri: String,
}

async fn token(
    State(idp): State<Arc<MockIdp>>,
    Form(body): Form<CodeExchange>,
) -> Result<Json<Value>, StatusCode> {
    if body.grant_type != "authorization_code" || body.redirect_uri != idp.callback_url {
        return Err(StatusCode::BAD_REQUEST);
    }
    let signed = idp
        .tokens_by_code
        .lock()
        .expect("mock authorization-code map poisoned")
        .remove(&body.code)
        .ok_or(StatusCode::BAD_REQUEST)?;
    idp.token_responses.fetch_add(1, Ordering::SeqCst);
    Ok(Json(json!({
        "access_token": "owned-mock-access-token",
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": signed
    })))
}

// Test-local read-only probe: production require_auth supplies these extensions.
// This is not a setup endpoint and adds nothing to the production public router.
async fn session_probe(Extension(user): Extension<AuthUser>) -> Json<Value> {
    Json(json!({
        "dashboard_session_id": user.dashboard_session_id,
        "user_id": user.user_id
    }))
}

struct Fixture {
    base: String,
    client: Client,
    idp: Arc<MockIdp>,
    _app: OwnedServer,
    _provider: OwnedServer,
}

fn require_proxy_free_process() {
    // reqwest's production adapter is deliberately exercised unchanged. Do not
    // mutate process-global environment from a concurrent Rust test. The future
    // parent gate must strip these variables from the test process environment.
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        assert!(
            std::env::var_os(key).is_none(),
            "callback diagnostic requires a proxy-free process"
        );
    }
}

impl Fixture {
    async fn new(pool: &PgPool) -> Self {
        require_proxy_free_process();
        let idp_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind owned IdP");
        let app_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind owned app");
        let base = format!(
            "http://{}",
            app_listener.local_addr().expect("owned app address")
        );
        let issuer = format!(
            "http://{}/",
            idp_listener.local_addr().expect("owned IdP address")
        );
        let idp = Arc::new(MockIdp {
            issuer: issuer.clone(),
            callback_url: format!("{base}{CALLBACK}"),
            client_secret: format!("owned-test-client-secret-{}", Uuid::new_v4()),
            tokens_by_code: Mutex::new(BTreeMap::new()),
            discoveries: AtomicUsize::new(0),
            jwks_reads: AtomicUsize::new(0),
            token_responses: AtomicUsize::new(0),
        });
        let provider = serve(
            idp_listener,
            Router::new()
                .route("/.well-known/openid-configuration", get(discovery))
                .route("/jwks", get(jwks))
                .route("/token", post(token))
                .with_state(idp.clone()),
        );
        let mut state = crate::test_support::app_state(pool.clone());
        let settings = &mut Arc::get_mut(&mut state)
            .expect("unique test state")
            .settings;
        settings.cookie_secure = false;
        settings.allow_insecure_dashboard_open = false;
        settings.oidc = Some(OidcConfig {
            issuer_url: issuer,
            client_id: CLIENT_ID.into(),
            client_secret: idp.client_secret.clone(),
            redirect_url: idp.callback_url.clone(),
            scopes: vec!["profile".into()],
            admin_group: None,
            operator_group: None,
            allowed_groups: vec![],
            auto_login: false,
        });
        let probe = Router::new()
            .route("/__test/session-origin", get(session_probe))
            .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth));
        let app = serve(
            app_listener,
            crate::auth::public_routes().merge(probe).with_state(state),
        );
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(8))
            .build()
            .expect("build bounded test client");
        Self {
            base,
            client,
            idp,
            _app: app,
            _provider: provider,
        }
    }

    async fn shutdown(self) {
        let Self {
            client,
            _app,
            _provider,
            ..
        } = self;
        drop(client);
        _app.shutdown().await;
        _provider.shutdown().await;
    }

    async fn start_login(&self) -> LoginRoundTrip {
        let mut request_url =
            Url::parse(&format!("{}/api/auth/oidc/login", self.base)).expect("owned login URL");
        request_url
            .query_pairs_mut()
            .append_pair("return_to", RETURN_TO);
        let response = send(self.client.get(request_url)).await;
        assert_eq!(
            response.status(),
            StatusCode::SEE_OTHER,
            "production login redirect"
        );
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .expect("login redirect Location");
        let url = Url::parse(location).expect("parse production authorization URL");
        assert!(
            url.as_str()
                .starts_with(&format!("{}authorize?", self.idp.issuer)),
            "redirect stays on owned IdP"
        );
        let query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let cookies = cookies(response.headers());
        let state = query
            .get("state")
            .expect("production generated state")
            .clone();
        let nonce = query
            .get("nonce")
            .expect("production generated nonce")
            .clone();
        assert!(
            !state.is_empty() && !nonce.is_empty(),
            "nonempty production state and nonce"
        );
        assert!(
            cookies.get("oidc_state") == Some(&state),
            "state cookie matches authorize URL"
        );
        assert!(
            cookies.get("oidc_nonce") == Some(&nonce),
            "nonce cookie matches authorize URL"
        );
        assert!(
            query.get("client_id").is_some_and(|v| v == CLIENT_ID),
            "production client id"
        );
        assert!(
            query.get("redirect_uri") == Some(&self.idp.callback_url),
            "production callback URI"
        );
        LoginRoundTrip {
            state,
            nonce,
            cookies,
        }
    }

    async fn callback(&self, login: &LoginRoundTrip, case: TokenCase) -> Response {
        let code = Uuid::new_v4().to_string();
        let signed = signed_token(&self.idp, &login.nonce, case);
        self.idp
            .tokens_by_code
            .lock()
            .expect("mock code map poisoned")
            .insert(code.clone(), signed);
        let state = if matches!(case, TokenCase::InvalidState) {
            "unrelated-state"
        } else {
            &login.state
        };
        let mut request_url =
            Url::parse(&format!("{}{CALLBACK}", self.base)).expect("owned callback URL");
        request_url
            .query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", state);
        send(
            self.client
                .get(request_url)
                .header(header::COOKIE, cookie_header(&login.cookies)),
        )
        .await
    }

    async fn assert_middleware_session(&self, cookie: &str, id: i64, owner: Uuid) {
        let response = send(
            self.client
                .get(format!("{}/__test/session-origin", self.base))
                .header(header::COOKIE, format!("session={cookie}")),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "production session middleware accepted callback cookie"
        );
        let body: Value = response
            .json()
            .await
            .unwrap_or_else(|_| panic!("probe JSON unavailable"));
        assert!(
            body["dashboard_session_id"] == json!(id),
            "middleware uses exact persisted session id"
        );
        assert!(
            body["user_id"] == json!(owner),
            "middleware resolves exact session owner"
        );
    }
}

struct LoginRoundTrip {
    state: String,
    nonce: String,
    cookies: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
enum TokenCase {
    Valid,
    InvalidState,
    InvalidNonce,
    InvalidIssuer,
    InvalidAudience,
    Expired,
    BadSignature,
}

fn signed_token(idp: &MockIdp, nonce: &str, case: TokenCase) -> String {
    let now = Utc::now();
    let issuer = if matches!(case, TokenCase::InvalidIssuer) {
        format!("{}different-issuer/", idp.issuer)
    } else {
        idp.issuer.clone()
    };
    let audience = if matches!(case, TokenCase::InvalidAudience) {
        "another-client"
    } else {
        CLIENT_ID
    };
    let (expires, issued) = if matches!(case, TokenCase::Expired) {
        (
            now - ChronoDuration::hours(1),
            now - ChronoDuration::hours(2),
        )
    } else {
        (
            now + ChronoDuration::minutes(5),
            now - ChronoDuration::seconds(1),
        )
    };
    let nonce = if matches!(case, TokenCase::InvalidNonce) {
        "another-nonce"
    } else {
        nonce
    };
    let claims = CoreIdTokenClaims::new(
        IssuerUrl::new(issuer).expect("owned issuer URL"),
        vec![Audience::new(audience.into())],
        expires,
        issued,
        StandardClaims::new(SubjectIdentifier::new(SUBJECT.into())),
        EmptyAdditionalClaims {},
    )
    .set_nonce(Some(Nonce::new(nonce.into())));
    // BadSignature varies only the signing secret, keeping well-formed claims
    // and the advertised/accepted HS256 algorithm. No compact-JWT manipulation.
    let key = CoreHmacKey::new(if matches!(case, TokenCase::BadSignature) {
        b"different-untrusted-test-signing-secret".to_vec()
    } else {
        idp.client_secret.as_bytes().to_vec()
    });
    CoreIdToken::new(
        claims,
        &key,
        CoreJwsSigningAlgorithm::HmacSha256,
        None,
        None,
    )
    .expect("maintained CoreIdToken signing")
    .to_string()
}

async fn send(request: RequestBuilder) -> Response {
    request
        .send()
        .await
        .unwrap_or_else(|_| panic!("bounded HTTP request failed (URL/response redacted)"))
}

fn cookies(headers: &HeaderMap) -> BTreeMap<String, String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| {
            let text = v.to_str().ok()?;
            let first = text.split(';').next()?;
            let (name, value) = first.split_once('=')?;
            Some((name.to_string(), value.to_string()))
        })
        .collect()
}

fn cookie_header(cookies: &BTreeMap<String, String>) -> String {
    cookies
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(sqlx::FromRow)]
struct StoredSession {
    id: i64,
    user_id: Uuid,
    authentication_method: String,
    oidc_issuer: Option<String>,
    oidc_subject: Option<String>,
    authenticated_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
}

async fn stored_session(pool: &PgPool, cookie: &str) -> StoredSession {
    let hash = crate::auth::secrets::sha256_hex_bytes(cookie.as_bytes());
    sqlx::query_as("SELECT id,user_id,authentication_method,oidc_issuer,oidc_subject,authenticated_at,expires_at FROM dashboard_sessions WHERE token_sha256_hex=$1")
        .bind(&hash).fetch_one(pool).await.expect("lookup session from actual response cookie")
}

async fn authority_snapshot(pool: &PgPool) -> Value {
    // Never debug-print this value: it includes private test session fields.
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
          'sessions',COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM dashboard_sessions s),'[]'::jsonb),
          'identities',COALESCE((SELECT jsonb_agg(to_jsonb(i) ORDER BY i.id) FROM dashboard_identities i),'[]'::jsonb),
          'users',COALESCE((SELECT jsonb_agg(to_jsonb(u) ORDER BY u.id) FROM dashboard_users u),'[]'::jsonb))")
        .fetch_one(pool).await.expect("snapshot test-owned authentication state")
}

#[sqlx::test]
async fn actual_callback_persists_only_validated_origin(pool: PgPool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        let fixture = Fixture::new(&pool).await;
        let login = fixture.start_login().await;
        let response = fixture.callback(&login, TokenCase::Valid).await;
        assert_eq!(
            response.status(),
            StatusCode::SEE_OTHER,
            "valid production callback"
        );
        assert!(
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                == Some(RETURN_TO),
            "preserves login return path"
        );
        let returned = cookies(response.headers());
        let cookie = returned
            .get("session")
            .expect("actual callback session cookie");
        assert!(!cookie.is_empty(), "nonempty callback session cookie");
        let row = stored_session(&pool, cookie).await;
        assert!(row.id > 0, "persisted dashboard session id");
        assert_eq!(row.authentication_method, "oidc");
        assert!(
            row.oidc_issuer.as_deref() == Some(fixture.idp.issuer.as_str()),
            "persisted exact validated issuer"
        );
        assert!(
            row.oidc_subject.as_deref() == Some(SUBJECT),
            "persisted exact validated subject"
        );
        assert!(
            row.authenticated_at.is_some_and(|at| at <= Utc::now()),
            "persisted authentication timestamp"
        );
        assert!(row.expires_at > Utc::now(), "callback session is live");
        assert!(
            identities::dashboard_identity_get_user_id(&pool, &fixture.idp.issuer, SUBJECT)
                .await
                .expect("callback-created identity lookup")
                == Some(row.user_id),
            "callback resolves validated identity to session owner"
        );
        fixture
            .assert_middleware_session(cookie, row.id, row.user_id)
            .await;
        let mut tx = pool.begin().await.expect("origin transaction");
        let origin = sessions::live_oidc_origin_on_conn(&mut tx, row.id, row.user_id, Utc::now())
            .await
            .expect("check real callback origin")
            .expect("real callback origin is live");
        assert_eq!(origin.session_id, row.id);
        assert_eq!(origin.expires_at, row.expires_at);
        tx.rollback().await.expect("release origin lock");
        assert_eq!(
            fixture.idp.token_responses.load(Ordering::SeqCst),
            1,
            "valid callback used real token endpoint"
        );
        assert_eq!(
            fixture.idp.discoveries.load(Ordering::SeqCst),
            2,
            "login and callback each used production discovery"
        );
        assert_eq!(
            fixture.idp.jwks_reads.load(Ordering::SeqCst),
            2,
            "production discovery fetched JWKS"
        );

        for (label, case) in [
            ("state", TokenCase::InvalidState),
            ("nonce", TokenCase::InvalidNonce),
            ("issuer", TokenCase::InvalidIssuer),
            ("audience", TokenCase::InvalidAudience),
            ("expiration", TokenCase::Expired),
            ("signature", TokenCase::BadSignature),
        ] {
            let login = fixture.start_login().await;
            let before = authority_snapshot(&pool).await;
            let exchanges = fixture.idp.token_responses.load(Ordering::SeqCst);
            let response = fixture.callback(&login, case).await;
            let expected_status = if matches!(case, TokenCase::InvalidState) {
                StatusCode::UNAUTHORIZED
            } else {
                // Current production handler maps maintained verifier errors
                // through internal_error (500). Do not invent a 401 contract.
                StatusCode::INTERNAL_SERVER_ERROR
            };
            assert_eq!(response.status(), expected_status, "reject invalid {label}");
            assert!(
                !cookies(response.headers()).contains_key("session"),
                "invalid {label} must issue no session cookie"
            );
            let expected_exchanges =
                exchanges + usize::from(!matches!(case, TokenCase::InvalidState));
            assert_eq!(
                fixture.idp.token_responses.load(Ordering::SeqCst),
                expected_exchanges,
                "invalid {label}: state fails before exchange; token cases reach actual exchange"
            );
            assert!(
                authority_snapshot(&pool).await == before,
                "invalid {label} changes no session, provenance, user or linked identity"
            );
        }
        fixture.shutdown().await;
    })
    .await
    .expect("callback scenarios exceeded 60s; owned guards aborted");
}

#[sqlx::test]
async fn actual_local_password_login_with_oidc_link_stays_local(pool: PgPool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        let fixture = Fixture::new(&pool).await;
        let password = Uuid::new_v4().to_string();
        let owner = crate::auth::users::service::create_user(
            &pool,
            "linked-local-login",
            &password,
            "viewer",
            "Linked local user",
        )
        .await
        .expect("create real Argon2-backed local account");
        identities::dashboard_identity_link(
            &pool,
            &fixture.idp.issuer,
            "account-link-not-authentication",
            owner,
        )
        .await
        .expect("link account identity without creating session provenance");
        let response = send(
            fixture
                .client
                .post(format!("{}/api/login", fixture.base))
                .json(&json!({"username": "linked-local-login", "password": password})),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "production password login succeeds"
        );
        let returned = cookies(response.headers());
        let cookie = returned
            .get("session")
            .expect("actual local login session cookie");
        let row = stored_session(&pool, cookie).await;
        assert_eq!(row.user_id, owner);
        assert_eq!(row.authentication_method, "local");
        assert!(
            row.oidc_issuer.is_none() && row.oidc_subject.is_none(),
            "account link cannot upgrade local authentication provenance"
        );
        assert!(
            row.authenticated_at.is_some(),
            "local authentication time is persisted"
        );
        fixture
            .assert_middleware_session(cookie, row.id, owner)
            .await;
        let mut tx = pool.begin().await.expect("local origin transaction");
        assert!(
            sessions::live_oidc_origin_on_conn(&mut tx, row.id, owner, Utc::now())
                .await
                .expect("check local session origin")
                .is_none(),
            "linked local login conveys no OIDC origin authority"
        );
        tx.rollback()
            .await
            .expect("release local session lookup transaction");
        assert_eq!(fixture.idp.discoveries.load(Ordering::SeqCst), 0);
        assert_eq!(
            fixture.idp.token_responses.load(Ordering::SeqCst),
            0,
            "local password flow made no OIDC exchange"
        );
        fixture.shutdown().await;
    })
    .await
    .expect("local login scenario exceeded 60s; owned guards aborted");
}

#[sqlx::test]
async fn logout_reports_delete_failure_then_revokes_exact_origin(pool: PgPool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        let fixture = Fixture::new(&pool).await;
        let login = fixture.start_login().await;
        let response = fixture.callback(&login, TokenCase::Valid).await;
        let cookies = cookies(response.headers());
        let cookie = cookies.get("session").expect("validated callback session");
        let stored = stored_session(&pool, cookie).await;
        sqlx::query("CREATE FUNCTION test_refuse_logout() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned logout failure fixture'; END $$")
            .execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER test_refuse_logout BEFORE DELETE ON dashboard_sessions FOR EACH ROW EXECUTE FUNCTION test_refuse_logout()")
            .execute(&pool).await.unwrap();
        let response = send(fixture.client.post(format!("{}/api/logout", fixture.base))
            .header(header::COOKIE, format!("session={cookie}"))).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(stored_session(&pool, cookie).await.id, stored.id);
        let successes: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action='logout' AND status='ok'")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(successes, 0);
        sqlx::query("DROP TRIGGER test_refuse_logout ON dashboard_sessions")
            .execute(&pool).await.unwrap();
        let response = send(fixture.client.post(format!("{}/api/logout", fixture.base))
            .header(header::COOKIE, format!("session={cookie}"))).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().contains("Max-Age=0"));
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM dashboard_sessions WHERE id=$1")
            .bind(stored.id).fetch_one(&pool).await.unwrap();
        assert_eq!(count, 0);
        fixture.shutdown().await;
    }).await.expect("bounded logout fixture");
}
