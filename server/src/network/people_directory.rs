//! One canonical family list. External subjects are obtained from the configured
//! provider's maintained preview API, never guessed from names/email/UID hashes.
use super::{authz, parent_session::ParentSession};
use crate::auth::users::db::lifecycle;
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgConnection;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct DirectoryPerson {
    pub issuer: String,
    pub subject: String,
    pub username: String,
    pub name: String,
    pub email: Option<String>,
    pub active: bool,
}
fn directory_configured() -> bool {
    std::env::var("VANTYR_AUTHENTIK_DIRECTORY_TOKEN").is_ok_and(|s| !s.trim().is_empty())
}
fn field(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}
async fn document(client: &reqwest::Client, url: reqwest::Url, token: &str) -> ApiResult<Value> {
    let response = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| ApiError::conflict("Authentik could not be reached"))?;
    if !response.status().is_success() {
        return Err(ApiError::conflict(
            "Authentik directory access was refused. Check its read permissions.",
        ));
    }
    if response.content_length().is_some_and(|n| n > 2_097_152) {
        return Err(ApiError::conflict(
            "Authentik directory response is too large",
        ));
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ApiError::conflict("Authentik directory response failed"))?
    {
        if bytes.len() + chunk.len() > 2_097_152 {
            return Err(ApiError::conflict(
                "Authentik directory response is too large",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::conflict("Authentik returned an invalid directory response"))
}
async fn fetch(s: &AppState) -> ApiResult<Vec<DirectoryPerson>> {
    let cfg = s
        .settings
        .oidc
        .as_ref()
        .ok_or_else(|| ApiError::conflict("Connect single sign-on first"))?;
    let token = std::env::var("VANTYR_AUTHENTIK_DIRECTORY_TOKEN")
        .map_err(|_| ApiError::conflict("Authentik directory is not connected"))?;
    if token.trim().is_empty() {
        return Err(ApiError::conflict("Authentik directory is not connected"));
    }
    let provider: u64 = std::env::var("VANTYR_AUTHENTIK_DIRECTORY_PROVIDER_ID")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| ApiError::conflict("Authentik provider needs configuration"))?;
    let root = reqwest::Url::parse(&cfg.issuer_url)
        .map_err(|_| ApiError::conflict("Invalid sign-in provider"))?;
    if root.scheme() != "https"
        || root.host_str().is_none()
        || !root.username().is_empty()
        || root.password().is_some()
        || root.query().is_some()
        || root.fragment().is_some()
    {
        return Err(ApiError::conflict(
            "Authentik requires a verified HTTPS provider",
        ));
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| ApiError::Internal(e.into()))?;
    // Verify this is the exact application provider, not another provider sharing the issuer.
    let provider_info = document(
        &client,
        root.join(&format!("/api/v3/providers/oauth2/{provider}/"))
            .map_err(|e| ApiError::Internal(e.into()))?,
        &token,
    )
    .await?;
    if provider_info["client_id"].as_str() != Some(cfg.client_id.as_str()) {
        return Err(ApiError::conflict(
            "Authentik directory must use this app’s sign-in provider",
        ));
    }
    let mut result = Vec::new();
    let mut subjects = std::collections::HashSet::new();
    for page in 1..=11 {
        let users = document(
            &client,
            root.join(&format!("/api/v3/core/users/?page={page}&page_size=100"))
                .map_err(|e| ApiError::Internal(e.into()))?,
            &token,
        )
        .await?;
        let entries = users["results"]
            .as_array()
            .ok_or_else(|| ApiError::conflict("Invalid Authentik user list"))?;
        for user in entries {
            let kind = user["type"].as_str().unwrap_or("");
            let username = user["username"].as_str().unwrap_or("");
            if !matches!(kind, "internal" | "external") || username == "AnonymousUser" {
                continue;
            }
            if result.len() >= 1024 {
                return Err(ApiError::conflict(
                    "Authentik directory exceeds 1024 people",
                ));
            }
            let pk = user["pk"]
                .as_u64()
                .ok_or_else(|| ApiError::conflict("Invalid Authentik user"))?;
            let preview = document(
                &client,
                root.join(&format!(
                    "/api/v3/providers/oauth2/{provider}/preview_user/?for_user={pk}"
                ))
                .map_err(|e| ApiError::Internal(e.into()))?,
                &token,
            )
            .await?;
            let claims = &preview["preview"];
            let subject = claims["sub"].as_str().unwrap_or("");
            if claims["iss"].as_str() != Some(cfg.issuer_url.as_str())
                || !field(subject, 1024)
                || !field(username, 120)
                || !subjects.insert(subject.to_string())
            {
                return Err(ApiError::conflict(
                    "Authentik returned an ambiguous sign-in identity",
                ));
            }
            let name = user["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(username)
                .trim();
            if !field(name, 120) {
                return Err(ApiError::conflict("Authentik returned an invalid name"));
            }
            result.push(DirectoryPerson {
                issuer: cfg.issuer_url.clone(),
                subject: subject.into(),
                username: username.into(),
                name: name.into(),
                email: claims["email"]
                    .as_str()
                    .filter(|s| s.len() <= 320)
                    .map(str::to_string),
                active: user["is_active"]
                    .as_bool()
                    .ok_or_else(|| ApiError::conflict("Invalid Authentik account state"))?,
            });
        }
        let more = users["pagination"]["next"]
            .as_u64()
            .is_some_and(|n| n > page);
        if !more {
            return Ok(result);
        }
    }
    Err(ApiError::conflict("Authentik directory has too many pages"))
}
async fn admin(conn: &mut PgConnection, actor: Uuid) -> ApiResult<()> {
    let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE id=$1 AND role='admin' AND login_enabled)").bind(actor).fetch_one(conn).await?;
    if !allowed {
        return Err(ApiError::forbidden());
    }
    Ok(())
}
async fn profile_for_account(
    conn: &mut PgConnection,
    hid: Uuid,
    uid: Uuid,
    name: &str,
) -> ApiResult<Uuid> {
    if let Some(id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM network_persons WHERE household_id=$1 AND account_user_id=$2",
    )
    .bind(hid)
    .bind(uid)
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(id);
    }
    let existing:Option<Uuid>=sqlx::query_scalar("SELECT min(f.person_id::text)::uuid FROM network_family_members f JOIN dashboard_identities i ON i.issuer=f.issuer AND i.subject=f.subject JOIN network_persons p ON p.id=f.person_id AND p.household_id=f.household_id WHERE f.household_id=$1 AND i.user_id=$2 AND p.account_user_id IS NULL HAVING count(DISTINCT f.person_id)=1").bind(hid).bind(uid).fetch_optional(&mut *conn).await?.flatten();
    if let Some(id) = existing {
        sqlx::query(
            "UPDATE network_persons SET account_user_id=$2 WHERE id=$1 AND household_id=$3",
        )
        .bind(id)
        .bind(uid)
        .bind(hid)
        .execute(&mut *conn)
        .await?;
        return Ok(id);
    }
    Ok(sqlx::query_scalar("INSERT INTO network_persons(household_id,display_name,account_user_id) VALUES($1,$2,$3) RETURNING id").bind(hid).bind(name).bind(uid).fetch_one(conn).await?)
}
pub(super) async fn import_on_conn(
    conn: &mut PgConnection,
    hid: Uuid,
    people: &[DirectoryPerson],
    hashes: &[String],
) -> ApiResult<usize> {
    if people.len() > 1024 || people.len() != hashes.len() {
        return Err(ApiError::bad_request("Invalid directory import"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut imported = 0;
    for (person, hash) in people.iter().zip(hashes) {
        if !field(&person.issuer, 2048)
            || !field(&person.subject, 1024)
            || !field(&person.username, 120)
            || !field(&person.name, 120)
            || !seen.insert((&person.issuer, &person.subject))
        {
            return Err(ApiError::bad_request("Invalid directory identity"));
        }
        let stored:Option<(Uuid,Option<Uuid>)>=sqlx::query_as("SELECT id,account_user_id FROM network_persons WHERE household_id=$1 AND directory_issuer=$2 AND directory_subject=$3").bind(hid).bind(&person.issuer).bind(&person.subject).fetch_optional(&mut *conn).await?;
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT user_id FROM dashboard_identities WHERE issuer=$1 AND subject=$2",
        )
        .bind(&person.issuer)
        .bind(&person.subject)
        .fetch_optional(&mut *conn)
        .await?;
        // An administrator may deliberately unlink SSO. Sync cannot undo it.
        if existing.is_none() && stored.as_ref().is_some_and(|(_, uid)| uid.is_some()) {
            continue;
        }
        let uid = if let Some(uid) = existing {
            uid
        } else {
            let taken: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE lower(username)=lower($1))",
            )
            .bind(&person.username)
            .fetch_one(&mut *conn)
            .await?;
            let username = if taken {
                format!(
                    "oidc-{}",
                    &crate::auth::secrets::sha256_hex_bytes(
                        format!("{}\0{}", person.issuer, person.subject).as_bytes()
                    )[..24]
                )
            } else {
                person.username.clone()
            };
            let uid:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role,display_name,login_enabled) VALUES($1,$2,'viewer',$3,false) RETURNING id").bind(username).bind(hash).bind(&person.name).fetch_one(&mut *conn).await?;
            sqlx::query("INSERT INTO dashboard_identities(issuer,subject,user_id,preferred_username,email,name,last_login_at) VALUES($1,$2,$3,$4,$5,$6,NULL)").bind(&person.issuer).bind(&person.subject).bind(uid).bind(&person.username).bind(&person.email).bind(&person.name).execute(&mut *conn).await?;
            uid
        };
        let pid = if let Some((pid, prior)) = stored {
            if prior.is_some_and(|u| u != uid) {
                return Err(ApiError::conflict(
                    "An existing person is linked to another account",
                ));
            }
            pid
        } else {
            profile_for_account(conn, hid, uid, &person.name).await?
        };
        sqlx::query("UPDATE network_persons SET account_user_id=$3,directory_issuer=COALESCE(directory_issuer,$4),directory_subject=COALESCE(directory_subject,$5),directory_active=$6 WHERE household_id=$1 AND id=$2")
            .bind(hid).bind(pid).bind(uid).bind(&person.issuer).bind(&person.subject).bind(person.active).execute(&mut *conn).await?;
        imported += 1;
    }
    ensure_accounts(conn, hid).await?;
    sqlx::query("UPDATE dashboard_people_settings SET managed_signin=true,directory_synced_at=clock_timestamp() WHERE singleton").execute(conn).await?;
    Ok(imported)
}
async fn ensure_accounts(conn: &mut PgConnection, hid: Uuid) -> ApiResult<()> {
    // Include pre-existing local/SSO accounts too, using stable IDs only.
    let accounts:Vec<(Uuid,String)>=sqlx::query_as("SELECT id,COALESCE(NULLIF(display_name,''),username) FROM dashboard_users ORDER BY id LIMIT 1025").fetch_all(&mut *conn).await?;
    if accounts.len() > 1024 {
        return Err(ApiError::conflict("Too many accounts"));
    }
    for (uid, name) in accounts {
        profile_for_account(conn, hid, uid, &name).await?;
    }
    Ok(())
}
async fn reconcile(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    if user.role != "admin" {
        return Err(ApiError::forbidden());
    }
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = s.db.begin().await?;
    lifecycle::account_lock(&mut tx).await?;
    super::db::lock_household(&mut tx, hid).await?;
    proof.lock_user(&mut tx, hid).await?;
    admin(&mut tx, user.user_id).await?;
    ensure_accounts(&mut tx, hid).await?;
    tx.commit().await?;
    Ok(Json(json!({"linked":true})))
}
async fn list(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let people:Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(p)||jsonb_build_object('display_name',COALESCE(NULLIF(u.display_name,''),p.display_name),'username',u.username,'role',u.role,'can_sign_in',COALESCE(u.login_enabled,false),'display_icon',u.display_icon,'sign_in_method',CASE WHEN EXISTS(SELECT 1 FROM dashboard_identities i WHERE i.user_id=u.id) THEN 'sso' ELSE 'local' END) FROM network_persons p LEFT JOIN dashboard_users u ON u.id=p.account_user_id WHERE p.household_id=$1 ORDER BY lower(COALESCE(NULLIF(u.display_name,''),p.display_name)),p.id LIMIT 1025").bind(hid).fetch_all(&s.db).await?;
    if people.len() > 1024 {
        return Err(ApiError::conflict("Too many people"));
    }
    let synced: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT directory_synced_at FROM dashboard_people_settings WHERE singleton",
    )
    .fetch_one(&s.db)
    .await?;
    Ok(Json(
        json!({"people":people,"directory_connected":directory_configured()&&s.settings.oidc.is_some(),"directory_synced_at":synced}),
    ))
}
async fn sync(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    if user.role != "admin" {
        return Err(ApiError::forbidden());
    }
    let proof = ParentSession::from_request(&user, &headers, true)?;
    {
        let mut tx = proof.begin(&s.db, hid).await?;
        admin(&mut tx, user.user_id).await?;
        tx.rollback().await?;
    }
    let people = tokio::time::timeout(Duration::from_secs(60), fetch(&s))
        .await
        .map_err(|_| ApiError::conflict("Authentik directory sync took too long"))??;
    let size = people.len();
    let hashes = tokio::task::spawn_blocking(move || {
        (0..size)
            .map(|_| crate::auth::secrets::hash_dashboard_password(&Uuid::new_v4().to_string()))
            .collect::<Result<Vec<_>, _>>()
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))??;
    let mut tx = s.db.begin().await?;
    lifecycle::account_lock(&mut tx).await?;
    super::db::lock_household(&mut tx, hid).await?;
    proof.lock_user(&mut tx, hid).await?;
    admin(&mut tx, user.user_id).await?;
    let imported = import_on_conn(&mut tx, hid, &people, &hashes).await?;
    proof.authorize(&mut tx, hid, true).await?;
    sqlx::query("INSERT INTO network_audit(household_id,actor,action,detail) VALUES($1,$2,'people_directory_sync',$3)").bind(hid).bind(user.user_id.to_string()).bind(json!({"imported":imported})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"imported":imported})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Access {
    enabled: bool,
    username: Option<String>,
    password: Option<String>,
}
async fn signin(
    Path((hid, pid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Access>,
) -> ApiResult<Json<Value>> {
    if user.role != "admin" {
        return Err(ApiError::forbidden());
    }
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let hash = if body.enabled && body.password.is_some() {
        let password = body.password.as_deref().unwrap_or_default();
        if password.len() < 8 || password.len() > 1024 {
            return Err(ApiError::bad_request(
                "Use a password of at least 8 characters",
            ));
        }
        Some(crate::auth::secrets::hash_dashboard_password(password)?)
    } else {
        None
    };
    let uid = {
        let mut tx = s.db.begin().await?;
        lifecycle::account_lock(&mut tx).await?;
        super::db::lock_household(&mut tx, hid).await?;
        proof.lock_user(&mut tx, hid).await?;
        admin(&mut tx, user.user_id).await?;
        let row:Option<(Option<Uuid>,String,Option<bool>)>=sqlx::query_as("SELECT account_user_id,display_name,directory_active FROM network_persons WHERE household_id=$1 AND id=$2 FOR UPDATE").bind(hid).bind(pid).fetch_optional(&mut *tx).await?;
        let (uid, name, active) = row.ok_or_else(|| ApiError::not_found("Person not found"))?;
        if body.enabled && active == Some(false) {
            return Err(ApiError::conflict("This account is disabled in Authentik"));
        }
        let uid = if let Some(uid) = uid {
            uid
        } else {
            if !body.enabled {
                return Ok(Json(json!({"enabled":false})));
            }
            let username = body.username.as_deref().unwrap_or("").trim();
            if !field(username, 120) {
                return Err(ApiError::bad_request("Choose a sign-in username"));
            }
            let hash = hash
                .as_deref()
                .ok_or_else(|| ApiError::bad_request("Set a password to enable local sign-in"))?;
            let taken: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE lower(username)=lower($1))",
            )
            .bind(username)
            .fetch_one(&mut *tx)
            .await?;
            if taken {
                return Err(ApiError::conflict("That username is already in use"));
            }
            let uid:Uuid=sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role,display_name,login_enabled) VALUES($1,$2,'viewer',$3,false) RETURNING id").bind(username).bind(hash).bind(name).fetch_one(&mut *tx).await?;
            sqlx::query(
                "UPDATE network_persons SET account_user_id=$3 WHERE household_id=$1 AND id=$2",
            )
            .bind(hid)
            .bind(pid)
            .bind(uid)
            .execute(&mut *tx)
            .await?;
            uid
        };
        tx.commit().await?;
        uid
    };
    lifecycle::set_login(&s.db, user.user_id, uid, body.enabled).await?;
    let _=sqlx::query("INSERT INTO network_audit(household_id,actor,action,detail) VALUES($1,$2,'person_signin_update',$3)").bind(hid).bind(user.user_id.to_string()).bind(json!({"person_id":pid,"account_user_id":uid,"enabled":body.enabled})).execute(&s.db).await;
    Ok(Json(json!({"enabled":body.enabled})))
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/network/households/{hid}/people", get(list))
        .route(
            "/network/households/{hid}/people/reconcile",
            post(reconcile),
        )
        .route("/network/households/{hid}/people/sync", post(sync))
        .route(
            "/network/households/{hid}/people/{pid}/sign-in",
            post(signin),
        )
}
