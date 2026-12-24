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
    tokens_by_code: Mutex<BTreeMap<String, CodeRecord>>,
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

struct CodeRecord {
    signed: String,
    redirect: String,
    challenge: Option<String>,
}
#[derive(Deserialize)]
struct CodeExchange {
    code: String,
    grant_type: String,
    redirect_uri: String,
    code_verifier: Option<String>,
}

async fn token(
    State(idp): State<Arc<MockIdp>>,
    Form(body): Form<CodeExchange>,
) -> Result<Json<Value>, StatusCode> {
    if body.grant_type != "authorization_code" {
        return Err(StatusCode::BAD_REQUEST);
    }
    let record = idp
        .tokens_by_code
        .lock()
        .expect("mock authorization-code map poisoned")
        .remove(&body.code)
        .ok_or(StatusCode::BAD_REQUEST)?;
    if record.redirect != body.redirect_uri {
        return Err(StatusCode::BAD_REQUEST);
    }
    if let Some(challenge) = record.challenge {
        let verifier = openidconnect::PkceCodeVerifier::new(
            body.code_verifier.ok_or(StatusCode::BAD_REQUEST)?,
        );
        if openidconnect::PkceCodeChallenge::from_code_verifier_sha256(&verifier).as_str()
            != challenge
        {
            return Err(StatusCode::BAD_REQUEST);
        }
    }
    idp.token_responses.fetch_add(1, Ordering::SeqCst);
    Ok(Json(json!({
        "access_token": "owned-mock-access-token",
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": record.signed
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

#[cfg(target_os = "linux")]
struct OwnedHome {
    root: std::path::PathBuf,
    control: Option<crate::local_control::Control>,
}
#[cfg(target_os = "linux")]
impl Drop for OwnedHome {
    fn drop(&mut self) {
        self.control.take();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
struct Fixture {
    state: Arc<crate::state::AppState>,
    #[cfg(target_os = "linux")]
    home: Option<OwnedHome>,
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
        Self::with_groups(pool, vec![], None).await
    }
    async fn with_groups(
        pool: &PgPool,
        allowed_groups: Vec<String>,
        admin_group: Option<String>,
    ) -> Self {
        Self::with_runtime(pool, allowed_groups, admin_group, false).await
    }
    async fn with_runtime(
        pool: &PgPool,
        allowed_groups: Vec<String>,
        admin_group: Option<String>,
        owned_home: bool,
    ) -> Self {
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
        settings.public_base_url = Some("https://family.example.test".into());
        settings.trusted_proxies =
            Arc::new(crate::http::trusted_proxy::TrustedProxies::parse_list("127.0.0.1/32").0);
        settings.oidc = Some(OidcConfig {
            issuer_url: issuer,
            client_id: CLIENT_ID.into(),
            client_secret: idp.client_secret.clone(),
            redirect_url: idp.callback_url.clone(),
            scopes: vec!["profile".into()],
            admin_group,
            operator_group: None,
            allowed_groups,
            auto_login: false,
        });
        #[cfg(target_os = "linux")]
        let home = if owned_home {
            use std::os::unix::fs::DirBuilderExt;
            let root = std::env::temp_dir().join(format!("vf-{}", Uuid::new_v4()));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&root)
                .unwrap();
            let mut home = OwnedHome {
                root: root.clone(),
                control: None,
            };
            Arc::get_mut(&mut state).unwrap().local_appliance = Some(Arc::new(
                crate::network::local_appliance::LocalAppliance::open(
                    root.join("dns"),
                    &root.join("control"),
                    Some("192.0.2.30".parse().unwrap()),
                    None,
                )
                .unwrap(),
            ));
            home.control = Some(
                crate::local_control::start(&root.join("control"), state.clone())
                    .await
                    .unwrap(),
            );
            Some(home)
        } else {
            None
        };
        let probe = Router::new()
            .route("/__test/session-origin", get(session_probe))
            .nest("/api", crate::network::routes())
            .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth));
        let app = serve(
            app_listener,
            crate::auth::public_routes()
                .merge(crate::network::family_routes())
                .merge(crate::network::device_routes())
                .merge(probe)
                .with_state(state.clone()),
        );
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(8))
            .build()
            .expect("build bounded test client");
        Self {
            state,
            #[cfg(target_os = "linux")]
            home,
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
            state,
            #[cfg(target_os = "linux")]
            home,
            base: _,
            idp: _,
        } = self;
        drop(client);
        _app.shutdown().await;
        _provider.shutdown().await;
        #[cfg(target_os = "linux")]
        drop(home);
        drop(state);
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
            .insert(
                code.clone(),
                CodeRecord {
                    signed,
                    redirect: self.idp.callback_url.clone(),
                    challenge: None,
                },
            );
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
    AllowedGroups,
    WrongGroups,
    OversizedGroups,
}

fn signed_token(idp: &MockIdp, nonce: &str, case: TokenCase) -> String {
    signed_identity(idp, nonce, case, SUBJECT)
}
fn signed_identity(idp: &MockIdp, nonce: &str, case: TokenCase, subject: &str) -> String {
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
    if matches!(
        case,
        TokenCase::AllowedGroups | TokenCase::WrongGroups | TokenCase::OversizedGroups
    ) {
        let groups = match case {
            TokenCase::AllowedGroups => vec!["family".into(), "parents".into()],
            TokenCase::WrongGroups => vec!["family-other".into(), "parents".into()],
            _ => vec!["family".into(); 65],
        };
        let claims = super::verified::ProviderIdTokenClaims::new(
            IssuerUrl::new(issuer).unwrap(),
            vec![Audience::new(audience.into())],
            expires,
            issued,
            StandardClaims::new(SubjectIdentifier::new(subject.into())),
            super::verified::ProviderClaims { groups },
        )
        .set_nonce(Some(Nonce::new(nonce.into())));
        return super::verified::ProviderIdToken::new(
            claims,
            &CoreHmacKey::new(idp.client_secret.as_bytes().to_vec()),
            CoreJwsSigningAlgorithm::HmacSha256,
            None,
            None,
        )
        .unwrap()
        .to_string();
    }
    let claims = CoreIdTokenClaims::new(
        IssuerUrl::new(issuer).expect("owned issuer URL"),
        vec![Audience::new(audience.into())],
        expires,
        issued,
        StandardClaims::new(SubjectIdentifier::new(subject.into())),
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
    let path = request
        .try_clone()
        .and_then(|r| r.build().ok())
        .map(|r| r.url().path().to_owned())
        .unwrap_or_default();
    let label = if path.starts_with("/device/network/web-protection/") {
        "private phone"
    } else if path.starts_with("/api/family/") {
        "family portal"
    } else if path.contains("/assignments") {
        "parent assignments"
    } else if path.contains("/persons") {
        "parent people"
    } else if path.contains("/devices") {
        "parent devices"
    } else if path.contains("/family") {
        "parent family access"
    } else if path.ends_with("/bootstrap") {
        "parent home bootstrap"
    } else {
        "dashboard authentication"
    };
    request.send().await.unwrap_or_else(|error| {
        panic!(
            "bounded {label} HTTP failed (timeout={}, connect={}; URL/body redacted)",
            error.is_timeout(),
            error.is_connect()
        )
    })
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

#[sqlx::test]
async fn authentic_provider_groups_gate_first_provisioning_and_preserve_managed_roles(
    pool: PgPool,
) {
    let fixture = Fixture::with_groups(&pool, vec!["family".into()], Some("parents".into())).await;
    let login = fixture.start_login().await;
    let response = fixture.callback(&login, TokenCase::AllowedGroups).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let id: Uuid = sqlx::query_scalar("SELECT id FROM dashboard_users WHERE role='admin'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let origin = stored_session(&pool, cookies(response.headers()).get("session").unwrap()).await;
    assert_eq!(origin.authentication_method, "oidc");
    // A subsequent valid IdP login must not overwrite the role an admin saved.
    let actor = crate::auth::users::service::create_user(
        &pool,
        "owned-role-admin",
        "owned-strong-password",
        "admin",
        "",
    )
    .await
    .unwrap();
    crate::auth::users::service::set_role(&pool, actor, id, "viewer")
        .await
        .unwrap();
    let login = fixture.start_login().await;
    assert_eq!(
        fixture
            .callback(&login, TokenCase::AllowedGroups)
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT role FROM dashboard_users WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        "viewer"
    );
    fixture.shutdown().await;
}

#[sqlx::test]
async fn wrong_or_oversized_provider_groups_do_not_create_an_account_or_session(pool: PgPool) {
    let fixture = Fixture::with_groups(&pool, vec!["family".into()], Some("parents".into())).await;
    for case in [TokenCase::WrongGroups, TokenCase::OversizedGroups] {
        let login = fixture.start_login().await;
        let response = fixture.callback(&login, case).await;
        assert!(!response.status().is_success() && !response.status().is_redirection());
        assert!(!cookies(response.headers()).contains_key("session"));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM dashboard_users")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM dashboard_sessions")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
    }
    fixture.shutdown().await;
}

const FAMILY_CALLBACK: &str = "https://family.example.test/api/family/callback";
const FAMILY_SESSION: &str = "__Host-vantyr-family";
struct FamilyLogin {
    state: String,
    code: String,
    browser: String,
}
impl Fixture {
    async fn family_start(&self, hid: Uuid) -> FamilyLogin {
        // The public route governor allows a burst of 8 and refills one a second: a
        // second per sign-in covers every start and callback of this flow.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let response = send(
            self.client
                .get(format!("{}/api/family/{hid}/login", self.base))
                .header("x-forwarded-proto", "https"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let redirect = Url::parse(
            response
                .headers()
                .get(header::LOCATION)
                .unwrap()
                .to_str()
                .unwrap(),
        )
        .unwrap();
        let q: BTreeMap<String, String> = redirect.query_pairs().into_owned().collect();
        assert_eq!(q["redirect_uri"], FAMILY_CALLBACK);
        assert_eq!(q["code_challenge_method"], "S256");
        let browser = cookies(response.headers())["__Host-vantyr-family-login"].clone();
        let code = Uuid::new_v4().to_string();
        self.idp.tokens_by_code.lock().unwrap().insert(
            code.clone(),
            CodeRecord {
                signed: signed_identity(
                    &self.idp,
                    &q["nonce"],
                    TokenCase::AllowedGroups,
                    "owned-child-subject",
                ),
                redirect: FAMILY_CALLBACK.into(),
                challenge: Some(q["code_challenge"].clone()),
            },
        );
        FamilyLogin {
            state: q["state"].clone(),
            code,
            browser,
        }
    }
    async fn family_callback(&self, login: &FamilyLogin, browser: &str) -> Response {
        let mut url = Url::parse(&format!("{}/api/family/callback", self.base)).unwrap();
        url.query_pairs_mut()
            .append_pair("code", &login.code)
            .append_pair("state", &login.state);
        send(
            self.client
                .get(url)
                .header("x-forwarded-proto", "https")
                .header(
                    header::COOKIE,
                    format!("__Host-vantyr-family-login={browser}"),
                ),
        )
        .await
    }
    async fn family_me(&self, token: &str) -> Response {
        send(
            self.client
                .get(format!("{}/api/family/me", self.base))
                .header("x-forwarded-proto", "https")
                .header(header::COOKIE, format!("{FAMILY_SESSION}={token}")),
        )
        .await
    }
}

#[cfg(target_os = "linux")]
#[sqlx::test]
async fn family_oidc_stays_isolated_and_parent_approval_and_revocation_are_current(pool: PgPool) {
    crate::network::run_owned_proxy_case(pool, |pool| Box::pin(case_family_phone(pool))).await;
}
#[cfg(target_os = "linux")]
async fn case_family_phone(pool: PgPool) {
    // Match the existing Home/proxy harness's cumulative budget; the OIDC,
    // handoff, revocation and per-request deadlines remain independently bounded.
    tokio::time::timeout(Duration::from_secs(180), async {
        let fixture =
            Fixture::with_runtime(&pool, vec!["family".into()], Some("parents".into()), true).await;
        // Parent uses the real ordinary callback, then normal network setup.
        let login = fixture.start_login().await;
        let parent = fixture.callback(&login, TokenCase::AllowedGroups).await;
        assert_eq!(parent.status(), StatusCode::SEE_OTHER);
        let parent_cookie = cookies(parent.headers())["session"].clone();
        let parent_origin = stored_session(&pool, &parent_cookie).await;
        let csrf: String =
            sqlx::query_scalar("SELECT csrf_token FROM dashboard_sessions WHERE id=$1")
                .bind(parent_origin.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let parent_request = |method: reqwest::Method, path: String| {
            fixture
                .client
                .request(method, format!("{}{path}", fixture.base))
                .header(header::COOKIE, format!("session={parent_cookie}"))
                .header("x-csrf-token", &csrf)
        };
        let response = send(
            parent_request(reqwest::Method::POST, "/api/network/bootstrap".into())
                // Durable first-run setup uses the maintained Home HTTP
                // harness's 20s bound, rather than the OIDC-only client's 8s.
                .timeout(Duration::from_secs(20))
                .json(&json!({"name":"Owned family"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let hid: Uuid = response.json::<Value>().await.unwrap()["household_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let family_path = format!("/api/network/households/{hid}/family");
        let response = send(
            parent_request(reqwest::Method::PUT, family_path.clone())
                .json(&json!({"enabled":true,"expected_revision":0})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let settings: Value = response.json().await.unwrap();
        assert_eq!(settings["callback_url"], FAMILY_CALLBACK);
        let response = send(
            parent_request(
                reqwest::Method::POST,
                format!("/api/network/households/{hid}/persons"),
            )
            .json(&json!({"display_name":"Child"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let person: Value = response.json().await.unwrap();
        let pid: Uuid = person["id"].as_str().unwrap().parse().unwrap();

        let login = fixture.family_start(hid).await;
        // A different browser cannot consume the server-held continuation.
        let wrong = "a".repeat(43);
        assert_eq!(
            fixture.family_callback(&login, &wrong).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let response = fixture.family_callback(&login, &login.browser).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers().get(header::LOCATION).unwrap(), "/family");
        let session_header = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .find(|h| h.to_str().unwrap().starts_with(FAMILY_SESSION))
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            session_header.contains("HttpOnly")
                && session_header.contains("Secure")
                && session_header.contains("SameSite=Lax")
        );
        let family_cookie = cookies(response.headers())[FAMILY_SESSION].clone();
        assert!(!cookies(response.headers()).contains_key("session"));
        assert_eq!(
            fixture
                .family_callback(&login, &login.browser)
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
            "one-use continuation"
        );
        let me = fixture.family_me(&family_cookie).await;
        assert_eq!(me.status(), StatusCode::OK);
        let me: Value = me.json().await.unwrap();
        assert_eq!(me["home_id"], json!(hid));
        assert_eq!(me["member"]["state"], "pending");
        assert!(me["member"]["person_id"].is_null());
        let mid: Uuid = me["member"]["id"].as_str().unwrap().parse().unwrap();
        let response = send(
            fixture
                .client
                .get(format!("{}/__test/session-origin", fixture.base))
                .header(header::COOKIE, format!("{FAMILY_SESSION}={family_cookie}")),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "family cookie grants no dashboard access"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM dashboard_users")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1,
            "family login creates no dashboard user"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM network_grants")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1,
            "family login creates no network grant"
        );

        // First parent approval resumes this exact verified pending identity;
        // a later person reassignment or revocation closes the old authority.
        let member_path = format!("{family_path}/members/{mid}");
        let response = send(
            parent_request(reqwest::Method::PATCH, member_path.clone())
                .json(&json!({"enabled":true,"person_id":pid,"expected_revision":0})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            fixture.family_me(&family_cookie).await.status(),
            StatusCode::OK,
            "initial approval resumes the same verified pending sign-in"
        );
        let login = fixture.family_start(hid).await;
        let response = fixture.family_callback(&login, &login.browser).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let family_cookie = cookies(response.headers())[FAMILY_SESSION].clone();
        let response = fixture.family_me(&family_cookie).await;
        let me: Value = response.json().await.unwrap();
        assert_eq!(me["member"]["state"], "approved");
        assert_eq!(me["member"]["person_id"], json!(pid));
        // Family writes require the exact independent CSRF and trusted origin.
        let logout_url = format!("{}/api/family/logout", fixture.base);
        let response = send(
            fixture
                .client
                .post(&logout_url)
                .header("x-forwarded-proto", "https")
                .header(header::COOKIE, format!("{FAMILY_SESSION}={family_cookie}"))
                .header("x-csrf-token", me["csrf_token"].as_str().unwrap()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = send(
            fixture
                .client
                .post(&logout_url)
                .header("x-forwarded-proto", "https")
                .header(header::ORIGIN, "https://family.example.test")
                .header(header::COOKIE, format!("{FAMILY_SESSION}={family_cookie}"))
                .header("x-csrf-token", me["csrf_token"].as_str().unwrap()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            fixture.family_me(&family_cookie).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let login = fixture.family_start(hid).await;
        let response = fixture.family_callback(&login, &login.browser).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let family_cookie = cookies(response.headers())[FAMILY_SESSION].clone();
        // Real family sign-in joins the existing private phone handoff and TLS
        // runtime, with only a parent's exact personal-device assignment.
        let child_me: Value = fixture
            .family_me(&family_cookie)
            .await
            .json()
            .await
            .unwrap();
        let family_csrf = child_me["csrf_token"].as_str().unwrap();
        let mut device_ids = Vec::new();
        for (key, label) in [
            ("aabbcc001122", "Child phone"),
            ("aabbcc001133", "Other phone"),
        ] {
            let response = send(
                parent_request(
                    reqwest::Method::POST,
                    format!("/api/network/households/{hid}/devices"),
                )
                .json(&json!({"canonical_key":key,"label":label,"device_type":"phone"})),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            device_ids.push(
                response.json::<Value>().await.unwrap()["id"]
                    .as_str()
                    .unwrap()
                    .parse::<Uuid>()
                    .unwrap(),
            );
        }
        let phone = device_ids[0];
        let response = send(
            parent_request(
                reqwest::Method::POST,
                format!("/api/network/households/{hid}/assignments"),
            )
            .json(&json!({"person_id":pid,"device_id":phone,"role":"member"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let assignment: Uuid = response.json::<Value>().await.unwrap()["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let (web, endpoint) = fixture.family_web_runtime(hid).await;
        // No silent manual fallback on the family path. This owned saved
        // scope fixture is separate from the actual UniFi discovery/CAS test.
        let response=fixture.family_devices(&family_cookie).await;
        let missing_scope:Value=response.json().await.unwrap();
        assert_eq!(missing_scope["setup_available"],false);
        assert_eq!(fixture.family_setup(&family_cookie,family_csrf,phone,false).await.status(),StatusCode::CONFLICT);
        sqlx::query("UPDATE network_households SET phone_network_scope=$2 WHERE id=$1").bind(hid)
            .bind(json!({"version":1,"revision":1,"connection_id":Uuid::new_v4(),"site_id":"home","connection_revision":1,"selected_at":Utc::now(),
                "network":{"network_id":"wifi","label":"Owned family Wi-Fi","ranges":["192.168.40.0/24"],"wifi_ssids":["Owned family Wi-Fi"],"fingerprint":"a".repeat(64)}}))
            .execute(&pool).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let response = fixture.family_devices(&family_cookie).await;
                assert_eq!(response.status(), StatusCode::OK);
                let devices: Value = response.json().await.unwrap();
                assert_eq!(devices["devices"].as_array().unwrap().len(), 1);
                assert_eq!(devices["devices"][0]["device_id"], json!(phone));
                if devices["setup_available"] == true {
                    break;
                }
            }
        })
        .await
        .expect("family setup becomes available from actual owned Home runtime");
        assert_eq!(
            fixture
                .family_setup(&family_cookie, family_csrf, device_ids[1], false)
                .await
                .status(),
            StatusCode::FORBIDDEN,
            "unassigned device cannot be enrolled"
        );
        let response = fixture
            .family_setup(&family_cookie, family_csrf, phone, false)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let created: Value = response.json().await.unwrap();
        let first = fixture.consume_phone_setup(hid, &created).await;
        assert_eq!(first["mode"],"home_wifi");
        assert_eq!(first["home_wifi"]["wifi_ssids"][0],"Owned family Wi-Fi");
        assert_eq!(
            fixture
                .family_setup(&family_cookie, family_csrf, phone, false)
                .await
                .status(),
            StatusCode::CONFLICT,
            "replacement must be explicit"
        );
        vantyr_network_proxy_denies_saved_domain(endpoint, &first).await;
        let renew = |handoff: &Value| {
            fixture
                .client
                .post(format!(
                    "{}/device/network/web-protection/renew",
                    fixture.base
                ))
                .header("x-forwarded-proto", "https")
                .bearer_auth(format!(
                    "{}.{}",
                    handoff["credential_id"].as_str().unwrap(),
                    handoff["secret"].as_str().unwrap()
                ))
                .json(&json!({}))
        };
        assert_eq!(send(renew(&first)).await.status(), StatusCode::OK);
        // Removing the exact assignment immediately closes renewal/profile
        // authority; no old session or secret can revive that view row.
        let response = send(parent_request(
            reqwest::Method::DELETE,
            format!("/api/network/households/{hid}/assignments/{assignment}"),
        ))
        .await;
        assert!(response.status().is_success());
        assert_eq!(send(renew(&first)).await.status(), StatusCode::UNAUTHORIZED);
        let response = send(
            parent_request(
                reqwest::Method::POST,
                format!("/api/network/households/{hid}/assignments"),
            )
            .json(&json!({"person_id":pid,"device_id":phone,"role":"member"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = fixture
            .family_setup(&family_cookie, family_csrf, phone, false)
            .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "deleted assignment cascaded only its family-issued setup"
        );
        let handoff = fixture
            .consume_phone_setup(hid, &response.json::<Value>().await.unwrap())
            .await;
        // A stale parent revision cannot revoke/replace a newer person link.
        let response = send(
            parent_request(reqwest::Method::PATCH, member_path.clone())
                .json(&json!({"enabled":false,"expected_revision":0})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = send(
            parent_request(reqwest::Method::PATCH, member_path)
                .json(&json!({"enabled":false,"expected_revision":1})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            send(renew(&handoff)).await.status(),
            StatusCode::UNAUTHORIZED,
            "member revocation closes phone renewal"
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let response = send(parent_request(
                    reqwest::Method::GET,
                    format!("/api/network/households/{hid}/web-protection/devices"),
                ))
                .await;
                let status: Value = response.json().await.unwrap();
                if status["service"]["phase"] == "not_enabled" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("real proxy closes its revoked family credential cohort");
        assert!(
            tokio::net::TcpStream::connect(endpoint).await.is_err(),
            "revoked-only listener actually stops"
        );
        web.stop().await;
        assert_eq!(
            fixture.family_me(&family_cookie).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let login = fixture.family_start(hid).await;
        assert_eq!(
            fixture
                .family_callback(&login, &login.browser)
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
            "revocation survives a new IdP login"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM network_family_sessions")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        let response = send(
            fixture
                .client
                .get(format!("{}/api/family/callback", fixture.base))
                .header("x-forwarded-proto", "https")
                .header(header::ACCEPT, "text/html"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers().get(header::LOCATION).unwrap(),
            "/family?signin=failed"
        );
        assert!(!cookies(response.headers()).contains_key(FAMILY_SESSION));
        fixture.shutdown().await;
    })
    .await
    .expect("bounded real family callback/approval flow");
}

#[cfg(target_os = "linux")]
impl Fixture {
    async fn family_web_runtime(
        &self,
        home: Uuid,
    ) -> (crate::network::home_proxy_runtime::Handle, SocketAddr) {
        use std::os::unix::fs::DirBuilderExt;
        let root = &self.home.as_ref().unwrap().root;
        let gateway: Uuid = sqlx::query_scalar(
            "SELECT id FROM network_gateways WHERE household_id=$1 AND kind='dns'",
        )
        .bind(home)
        .fetch_one(&self.state.db)
        .await
        .unwrap();
        // Save an owned accepted bundle through the maintained store. No DNS
        // listener, external lookup, public list download or router is involved.
        let config=vantyr_network_dns::Config::parse(&serde_json::to_vec(&json!({
            "household_id":home,"policy_revision":1,"timezone":"UTC","stale_after_secs":0,
            "bind":{"address":"127.0.0.1","port":0},"upstreams":["127.0.0.1:9"],
            "profiles":{"home":[{"effect":"deny","match":{"type":"suffix","value":"blocked.family.test"},"reason":"Family block"},
                {"effect":"allow","match":{"type":"any"},"reason":"Home"}]},"default_device_profile":"home"
        })).unwrap()).unwrap();
        let store = vantyr_network_dns::bundle::BundleStore::open_with_limit(
            root.join("dns/bundle.json"),
            home,
            gateway.to_string(),
            vantyr_network_dns::bundle::BundleValidator,
            vantyr_network_dns::MAX_FILTER_BUNDLE_BYTES,
        )
        .unwrap();
        store
            .apply(
                vantyr_network_dns::bundle::Bundle::build(&config, Utc::now()).unwrap(),
                Utc::now(),
            )
            .unwrap();
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = reservation.local_addr().unwrap();
        drop(reservation);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(root.join("web"))
            .unwrap();
        let options = crate::network::home_proxy_runtime::Options {
            directory: root.join("web/certificates"),
            endpoint,
            bind_address: endpoint.ip(),
            dns_server: "127.0.0.1:9".parse().unwrap(),
            dns_worker: gateway.to_string(),
        };
        options.validate(&root.join("dns")).unwrap();
        let service = crate::network::home_proxy_runtime::start(
            Arc::downgrade(&self.state),
            self.state.home_web_protection.clone(),
            options,
        );
        (service, endpoint)
    }
    async fn family_devices(&self, token: &str) -> Response {
        tokio::time::sleep(Duration::from_secs(1)).await;
        send(
            self.client
                .get(format!("{}/api/family/devices", self.base))
                .header("x-forwarded-proto", "https")
                .header(header::COOKIE, format!("{FAMILY_SESSION}={token}")),
        )
        .await
    }
    async fn family_setup(&self, token: &str, csrf: &str, device: Uuid, replace: bool) -> Response {
        tokio::time::sleep(Duration::from_secs(1)).await;
        send(
            self.client
                .post(format!("{}/api/family/devices/{device}/setup", self.base))
                .header("x-forwarded-proto", "https")
                .header(header::ORIGIN, "https://family.example.test")
                .header(header::COOKIE, format!("{FAMILY_SESSION}={token}"))
                .header("x-csrf-token", csrf)
                .json(&json!({"replace_existing":replace})),
        )
        .await
    }
    async fn consume_phone_setup(&self, home: Uuid, created: &Value) -> Value {
        let url = Url::parse(created["setup_url"].as_str().unwrap()).unwrap();
        assert_eq!(
            url.origin().ascii_serialization(),
            "https://family.example.test"
        );
        assert_eq!(url.path(), "/network/device-setup");
        let token = url.fragment().unwrap();
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let response = send(
                    self.client
                        .post(format!("{}/device/network/web-protection/setup", self.base))
                        .header("x-forwarded-proto", "https")
                        .json(&json!({"token":token})),
                )
                .await;
                assert_eq!(response.status(), StatusCode::OK);
                let value: Value = response.json().await.unwrap();
                if value["ready"] == true {
                    break;
                }
                assert!(value.get("secret").is_none());
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        })
        .await
        .unwrap_or_else(|error| {
            panic!(
                "family phone runtime preparation: {error}; phase={}",
                self.state.home_web_protection.status_for(home).phase
            )
        });
        let response = send(
            self.client
                .post(format!("{}/device/network/web-protection/setup", self.base))
                .header("x-forwarded-proto", "https")
                .json(&json!({"token":token,"consume":true})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        response.json().await.unwrap()
    }
}

#[cfg(target_os = "linux")]
async fn vantyr_network_proxy_denies_saved_domain(endpoint: SocketAddr, handoff: &Value) {
    use base64::Engine as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let cert = base64::engine::general_purpose::STANDARD
        .decode(handoff["certificate_der_base64"].as_str().unwrap())
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(cert))
        .unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let socket = tokio::net::TcpStream::connect(endpoint).await.unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(
            rustls::pki_types::ServerName::IpAddress(endpoint.ip().into()),
            socket,
        )
        .await
        .unwrap();
    let basic = base64::engine::general_purpose::STANDARD.encode(format!(
        "{}:{}",
        handoff["credential_id"].as_str().unwrap(),
        handoff["secret"].as_str().unwrap()
    ));
    tls.write_all(format!("GET http://blocked.family.test/ HTTP/1.1\r\nHost: blocked.family.test\r\nProxy-Authorization: Basic {basic}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let response = tokio::time::timeout(Duration::from_secs(5), async {
        let mut bytes = Vec::new();
        while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut buffer = [0u8; 1024];
            let n = tls.read(&mut buffer).await.unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&buffer[..n]);
            assert!(bytes.len() < 8192);
        }
        bytes
    })
    .await
    .expect("real family TLS proxy response");
    assert!(
        response.starts_with(b"HTTP/1.1 403 "),
        "saved family block must be enforced over verified TLS"
    );
}
