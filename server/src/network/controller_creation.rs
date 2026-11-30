//! Parent-reviewed resource preparation. Reuse the controller operation lease,
//! credential custody and exact dashboard authority; no background provisioner.
//! IDs are journaled between writes. An uncertain CREATE is never repeated.
use super::{
    controller_custody::WifiKeyScope, controller_db as storage, controller_service as controllers,
    controller_setup, parent_session::ParentSession,
};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{DefaultBodyLimit, Extension, Path, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use base64::Engine;
use chrono::{DateTime, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use secrecy::SecretString;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use std::sync::Arc;
use uuid::Uuid;
use vantyr_network_unifi::{
    session::SessionClient,
    session_provision::{NetworkSelection, ProvisioningDraft},
    session_provision_execute::{CreationPlan, CONTRACT},
    ControllerIdentity,
};

// No Debug/Serialize: this internal row contains encrypted key material.
#[derive(FromRow)]
struct Creation {
    operation_id: Option<Uuid>,
    credential_key_id: Uuid,
    wifi_key_ciphertext: Vec<u8>,
    owns_network: bool,
    stage: String,
    network_id: Option<String>,
    network_fingerprint: Option<String>,
    wifi_id: Option<String>,
    wifi_fingerprint: Option<String>,
}
async fn load(conn: &mut PgConnection, hid: Uuid, cid: Uuid, pid: Uuid) -> ApiResult<Creation> {
    sqlx::query_as("SELECT operation_id,credential_key_id,wifi_key_ciphertext,owns_network,stage,network_id,network_fingerprint,wifi_id,wifi_fingerprint FROM network_controller_creations WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 FOR UPDATE")
        .bind(hid).bind(cid).bind(pid).fetch_optional(conn).await?
        .ok_or_else(||ApiError::not_found("Network preparation not found"))
}
fn scope(hid: Uuid, cid: Uuid, pid: Uuid) -> WifiKeyScope {
    WifiKeyScope {
        household_id: hid,
        connection_id: cid,
        plan_id: pid,
    }
}
fn unavailable() -> ApiError {
    ApiError::conflict("Network preparation needs a fresh review")
}
fn view(pid: Uuid, row: &Creation) -> Value {
    json!({"plan_id":pid,"operation_id":row.operation_id,"stage":row.stage,
        "network_id":row.network_id,"wifi_id":row.wifi_id,
        "wifi_enabled_at_preparation":row.wifi_fingerprint.as_ref().map(|_|false),
        "network_creation_verified":row.network_fingerprint.is_some(),
        "join_available":false,"network_created":row.owns_network && row.network_id.is_some()})
}
fn digest(value: &Value) -> ApiResult<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| unavailable())?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
fn selected(row: &storage::ConnectionRow, site: &str) -> ApiResult<()> {
    let sites: Vec<String> =
        serde_json::from_value(row.site_allowlist.clone()).map_err(|_| unavailable())?;
    if row.auth_kind != "session" || !sites.iter().any(|s| s == site) {
        return Err(ApiError::forbidden());
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choices {
    expected_revision: i64,
    site_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    expected_revision: i64,
    site_id: String,
    draft: ProvisioningDraft,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    plan_id: Uuid,
    request_id: Uuid,
    approved: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    plan_id: Uuid,
    request_id: Uuid,
}

async fn read_connection(
    s: &AppState,
    proof: &ParentSession,
    hid: Uuid,
    cid: Uuid,
    revision: i64,
    site: &str,
) -> ApiResult<storage::ConnectionRow> {
    let mut tx = proof.begin(&s.db, hid).await?;
    let row = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    if revision <= 0 || row.revision != revision {
        return Err(unavailable());
    }
    selected(&row, site)?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(row)
}
async fn choices(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Choices>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let row = read_connection(&s, &proof, hid, cid, body.expected_revision, &body.site_id).await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let result = client.provisioning_inventory(&body.site_id).await;
    let _ = client.logout().await;
    let inventory = result.map_err(controllers::controller_error)?;
    let suggestion = inventory.network_suggestion();
    let address = controller_setup::dns_address(&s, hid).await?;
    let networks:Vec<Value>=inventory.networks.iter().map(|n|json!({"id":n.id,"name":n.name,
        "dns_ready":match address.ip(){std::net::IpAddr::V4(ip)=>inventory.network_uses_dns(&n.id,ip),_=>false}})).collect();
    read_connection(&s, &proof, hid, cid, row.revision, &body.site_id).await?;
    Ok(Json(
        json!({"connection_revision":row.revision,"network_suggestion":suggestion,"networks":networks,
        "user_groups":inventory.user_groups,"wlan_groups":inventory.wlan_groups,"ap_groups":inventory.ap_groups}),
    ))
}
async fn preview(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Preview>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let row = read_connection(&s, &proof, hid, cid, body.expected_revision, &body.site_id).await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let observed = async {
        let version = client.application_version_for_site(&body.site_id).await?;
        let inventory = client.provisioning_inventory(&body.site_id).await?;
        Ok::<_, vantyr_network_unifi::Error>((version, inventory))
    }
    .await;
    let _ = client.logout().await;
    let (version, inventory) = observed.map_err(controllers::controller_error)?;
    let address = controller_setup::dns_address(&s, hid).await?;
    let std::net::IpAddr::V4(dns) = address.ip() else {
        return Err(ApiError::bad_request("Home DNS needs an IPv4 address"));
    };
    // dns_address selects the owned LAN53 endpoint. Its existing test-only
    // port override permits the same real UDP/TCP checks on an owned listener.
    if !controller_setup::answered(&controller_setup::dns_check(address).await) {
        return Err(ApiError::conflict("Check home DNS before preparing Wi-Fi"));
    }
    let mut tx = proof.begin(&s.db, hid).await?;
    let current = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    if current.revision != row.revision {
        return Err(unavailable());
    }
    selected(&current, &body.site_id)?;
    controllers::require_idle(&mut tx, hid, cid).await?;
    let now = proof.authorize(&mut tx, hid, false).await?;
    let plan = CreationPlan::new(
        ControllerIdentity {
            authority: client.authority(),
            site_id: body.site_id,
            application_version: version,
            api_doc_version: CONTRACT.into(),
        },
        body.draft,
        dns,
        &inventory,
        now,
    )
    .map_err(|error| {
        if matches!(&error, vantyr_network_unifi::Error::Conflict(field)
            if field == "router service subnet" || field == "network subnet")
            || matches!(
                &error,
                vantyr_network_unifi::Error::Unavailable("router address reservations")
            )
        {
            return controllers::controller_error(error);
        }
        match error {
            vantyr_network_unifi::Error::InvalidPlan(code) if code == "home_dns_required" => {
                ApiError::conflict("Connect home DNS on this network before creating Wi-Fi")
            }
            _ => {
                ApiError::bad_request("Choose an unused network and Wi-Fi name with valid settings")
            }
        }
    })?;
    storage::prune_expired_plans_on_conn(&mut tx, hid, cid, now).await?;
    if storage::count_plans(&mut tx, hid, cid).await? >= storage::TARGET_MAX_PLANS_PER_CONNECTION {
        return Err(unavailable());
    }
    let pid = Uuid::new_v4();
    let store = controllers::custody(&s.controller_credentials)?;
    let mut random = [0u8; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| unavailable())?;
    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random);
    random.fill(0);
    let key = SecretString::from(key);
    use secrecy::ExposeSecret;
    let encrypted = store
        .seal_wifi_key(scope(hid, cid, pid), key.expose_secret().as_bytes())
        .map_err(|_| unavailable())?;
    let value = serde_json::to_value(&plan).map_err(|_| unavailable())?;
    storage::insert_plan(
        &mut tx,
        pid,
        hid,
        cid,
        row.revision,
        &value,
        &plan.fingerprint,
        plan.expires_at,
        Some(proof.user()),
    )
    .await?;
    let (owns, network) = match &plan.draft.network {
        NetworkSelection::New { .. } => (true, None),
        NetworkSelection::Existing { network_id } => (false, Some(network_id.clone())),
    };
    sqlx::query("INSERT INTO network_controller_creations(household_id,connection_id,plan_id,credential_key_id,wifi_key_ciphertext,owns_network,stage,network_id) VALUES($1,$2,$3,$4,$5,$6,'preview',$7)")
        .bind(hid).bind(cid).bind(pid).bind(store.key_id()).bind(encrypted).bind(owns).bind(network).execute(&mut *tx).await?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"plan_id":pid,"connection_revision":row.revision,"plan":value,
        "wifi_enabled":false,"join_available":false}),
    ))
}

struct Run<'a> {
    s: &'a AppState,
    proof: &'a ParentSession,
    hid: Uuid,
    cid: Uuid,
    pid: Uuid,
    op: Uuid,
    revision: i64,
    plan: CreationPlan,
}
impl Run<'_> {
    // Called AFTER preflight I/O and immediately BEFORE each consumed POST.
    async fn intent(
        &self,
        client: &SessionClient,
        from: &str,
        to: &str,
    ) -> ApiResult<DateTime<Utc>> {
        let mut tx = self.proof.begin(&self.s.db, self.hid).await?;
        let row = storage::lock_connection(&mut tx, self.hid, self.cid)
            .await?
            .ok_or_else(unavailable)?;
        if row.revision != self.revision {
            return Err(unavailable());
        }
        selected(&row, &self.plan.identity.site_id)?;
        let now = self.proof.authorize(&mut tx, self.hid, false).await?;
        self.plan
            .validate(client, now, false)
            .map_err(controllers::controller_error)?;
        let changed=sqlx::query("UPDATE network_controller_operations SET lease_expires_at=$4 + interval '90 seconds' WHERE household_id=$1 AND connection_id=$2 AND id=$3 AND state='running' AND lease_expires_at>$4")
            .bind(self.hid).bind(self.cid).bind(self.op).bind(now).execute(&mut *tx).await?.rows_affected();
        if changed != 1 {
            return Err(unavailable());
        }
        let changed=sqlx::query("UPDATE network_controller_creations SET stage=$6,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4 AND stage=$5")
            .bind(self.hid).bind(self.cid).bind(self.pid).bind(self.op).bind(from).bind(to).execute(&mut *tx).await?.rows_affected();
        if changed != 1 {
            return Err(unavailable());
        }
        tx.commit().await?;
        Ok(now + chrono::Duration::seconds(90))
    }
    // Receipt persistence is allowed even if authority expired after the wire
    // request: losing the parent must not lose the ID of a created resource.
    async fn record_id(&self, wifi: bool, id: &str) -> ApiResult<()> {
        let sql = if wifi {
            "UPDATE network_controller_creations SET wifi_id=$5,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4 AND stage='wifi_creating' AND wifi_id IS NULL"
        } else {
            "UPDATE network_controller_creations SET network_id=$5,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4 AND stage='network_creating' AND network_id IS NULL"
        };
        if sqlx::query(sql)
            .bind(self.hid)
            .bind(self.cid)
            .bind(self.pid)
            .bind(self.op)
            .bind(id)
            .execute(&self.s.db)
            .await?
            .rows_affected()
            != 1
        {
            return Err(unavailable());
        }
        Ok(())
    }
    async fn verified(&self, wifi: bool, hash: &str) -> ApiResult<()> {
        let sql = if wifi {
            "UPDATE network_controller_creations SET wifi_fingerprint=$5,stage='prepared',updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4 AND stage='wifi_creating'"
        } else {
            "UPDATE network_controller_creations SET network_fingerprint=$5,stage='network_created',updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4 AND stage='network_creating'"
        };
        if sqlx::query(sql)
            .bind(self.hid)
            .bind(self.cid)
            .bind(self.pid)
            .bind(self.op)
            .bind(hash)
            .execute(&self.s.db)
            .await?
            .rows_affected()
            != 1
        {
            return Err(unavailable());
        }
        Ok(())
    }
    async fn prepare(
        &self,
        client: &SessionClient,
        row: &Creation,
        key: &SecretString,
    ) -> ApiResult<()> {
        let (network, network_hash) = if row.owns_network && row.stage == "preview" {
            let request = client
                .prepare_network_creation(&self.plan, Utc::now())
                .await
                .map_err(controllers::controller_error)?;
            let deadline = self.intent(client, "preview", "network_creating").await?;
            let ack = client
                .send_creation_once(request.expires_no_later_than(deadline))
                .await
                .map_err(controllers::controller_error)?;
            let id = ack.resource_id.ok_or_else(unavailable)?;
            self.record_id(false, &id).await?;
            let hash = client
                .verify_created_network(&self.plan, &id)
                .await
                .map_err(controllers::controller_error)?;
            self.verified(false, &hash).await?;
            (id, Some(hash))
        } else {
            (
                row.network_id.clone().ok_or_else(unavailable)?,
                row.network_fingerprint.clone(),
            )
        };
        let request = client
            .prepare_wifi_creation(
                &self.plan,
                &network,
                key,
                network_hash.as_deref(),
                Utc::now(),
            )
            .await
            .map_err(controllers::controller_error)?;
        let deadline = self
            .intent(
                client,
                if row.owns_network {
                    "network_created"
                } else {
                    "preview"
                },
                "wifi_creating",
            )
            .await?;
        let ack = client
            .send_creation_once(request.expires_no_later_than(deadline))
            .await
            .map_err(controllers::controller_error)?;
        let id = ack.resource_id.ok_or_else(unavailable)?;
        self.record_id(true, &id).await?;
        let hash = client
            .verify_created_wifi(&self.plan, &id, &network, key)
            .await
            .map_err(controllers::controller_error)?;
        self.verified(true, &hash).await?;
        Ok(())
    }
}

async fn apply(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Apply>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    if !body.approved || body.plan_id.is_nil() || body.request_id.is_nil() {
        return Err(ApiError::bad_request(
            "Review and approve the network change first",
        ));
    }
    let _permit = controllers::controller_io()?;
    let request_hash =
        digest(&json!({"plan_id":body.plan_id,"approved":true,"action":"prepare_network_wifi"}))?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let connection = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let now = proof.authorize(&mut tx, hid, false).await?;
    controller_setup::expire_owned(&mut tx, hid, cid, now).await?;
    if let Some(prior) =
        storage::find_operation_by_request(&mut tx, hid, cid, body.request_id).await?
    {
        if prior.request_sha256 != request_hash {
            return Err(ApiError::conflict("Change ID was already used"));
        }
        let row = load(&mut tx, hid, cid, body.plan_id).await?;
        tx.commit().await?;
        return Ok(Json(view(body.plan_id, &row)));
    }
    controllers::require_idle(&mut tx, hid, cid).await?;
    let saved = storage::find_plan(&mut tx, hid, cid, body.plan_id)
        .await?
        .ok_or_else(unavailable)?;
    let plan: CreationPlan = serde_json::from_value(saved.body).map_err(|_| unavailable())?;
    if connection.revision != saved.connection_revision || plan.fingerprint != saved.fingerprint {
        return Err(unavailable());
    }
    selected(&connection, &plan.identity.site_id)?;
    let row = load(&mut tx, hid, cid, body.plan_id).await?;
    if !matches!(row.stage.as_str(), "preview" | "network_created") {
        return Err(ApiError::conflict(
            "Check the previous network preparation before continuing",
        ));
    }
    let store = controllers::custody(&s.controller_credentials)?;
    if store.key_id() != row.credential_key_id {
        return Err(unavailable());
    }
    let secret = store
        .unseal_wifi_key(scope(hid, cid, body.plan_id), &row.wifi_key_ciphertext)
        .map_err(|_| unavailable())?;
    let key = SecretString::from(
        std::str::from_utf8(secret.expose())
            .map_err(|_| unavailable())?
            .to_owned(),
    );
    let client = controllers::stored_session(&connection, store)?;
    plan.validate(&client, now, false)
        .map_err(controllers::controller_error)?;
    if storage::count_operations(&mut tx, hid, cid).await?
        >= storage::TARGET_MAX_OPERATIONS_PER_CONNECTION
    {
        return Err(unavailable());
    }
    let op = Uuid::new_v4();
    let reserved = storage::reserve_operation(
        &mut tx,
        &storage::NewOperation {
            id: op,
            household_id: hid,
            connection_id: cid,
            plan_id: body.plan_id,
            kind: "apply",
            request_id: body.request_id,
            request_sha256: &request_hash,
            lease_expires_at: now + chrono::Duration::seconds(90),
        },
    )
    .await?;
    if !matches!(reserved, storage::ReserveOutcome::Reserved(_)) {
        return Err(unavailable());
    }
    sqlx::query("UPDATE network_controller_creations SET operation_id=$4,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3")
        .bind(hid).bind(cid).bind(body.plan_id).bind(op).execute(&mut *tx).await?;
    tx.commit().await?;
    let run = Run {
        s: &s,
        proof: &proof,
        hid,
        cid,
        pid: body.plan_id,
        op,
        revision: connection.revision,
        plan,
    };
    let result = async {
        let address = controller_setup::dns_address(&s, hid).await?;
        if address.ip() != std::net::IpAddr::V4(run.plan.dns_address)
            || !controller_setup::answered(&controller_setup::dns_check(address).await)
        {
            return Err(unavailable());
        }
        run.prepare(&client, &row, &key).await
    }
    .await;
    let _ = client.logout().await;
    // Fixed result codes only. No controller body/secret enters an audit row.
    let mut tx = s.db.begin().await?;
    super::db::lock_household(&mut tx, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let current = load(&mut tx, hid, cid, body.plan_id).await?;
    let uncertain = matches!(
        current.stage.as_str(),
        "network_creating" | "wifi_creating" | "uncertain" | "network_uncertain" | "wifi_uncertain"
    );
    if uncertain {
        sqlx::query("UPDATE network_controller_creations SET stage=CASE WHEN stage IN ('network_creating','network_created','network_uncertain') THEN 'network_uncertain' WHEN stage IN ('wifi_creating','wifi_uncertain') THEN 'wifi_uncertain' ELSE 'uncertain' END,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4")
        .bind(hid).bind(cid).bind(body.plan_id).bind(op).execute(&mut *tx).await?;
    }
    let finished: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    storage::finalize_operation(
        &mut tx,
        hid,
        cid,
        op,
        "apply",
        if result.is_ok() {
            "applied_verified"
        } else if uncertain {
            "uncertain"
        } else {
            "rejected"
        },
        Some(if result.is_ok() {
            "resources_prepared_wifi_disabled"
        } else {
            "creation_needs_check"
        }),
        finished,
    )
    .await?;
    tx.commit().await?;
    // Final observations survive session expiry. Reauthorize separately before
    // returning anything to the browser; failure cannot undo the journal.
    let mut tx = proof.begin(&s.db, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let current = load(&mut tx, hid, cid, body.plan_id).await?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    result?;
    Ok(Json(view(body.plan_id, &current)))
}
async fn status(
    Path((hid, cid, pid)): Path<(Uuid, Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let row = load(&mut tx, hid, cid, pid).await?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(Json(view(pid, &row)))
}

/// Read-back recovery never creates resources, extends a creation preview or
/// guesses an ID from a name. With no returned network ID, complete inventory
/// must prove all proposed resource names/addressing remain available.
async fn check(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Check>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    if body.plan_id.is_nil() || body.request_id.is_nil() {
        return Err(unavailable());
    }
    let _permit = controllers::controller_io()?;
    let request_hash = digest(&json!({"plan_id":body.plan_id,"action":"check_network_wifi"}))?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let connection = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let now = proof.authorize(&mut tx, hid, false).await?;
    controller_setup::expire_owned(&mut tx, hid, cid, now).await?;
    if let Some(prior) =
        storage::find_operation_by_request(&mut tx, hid, cid, body.request_id).await?
    {
        if prior.request_sha256 != request_hash {
            return Err(ApiError::conflict("Change ID was already used"));
        }
        let row = load(&mut tx, hid, cid, body.plan_id).await?;
        tx.commit().await?;
        return Ok(Json(view(body.plan_id, &row)));
    }
    controllers::require_idle(&mut tx, hid, cid).await?;
    let saved = storage::find_plan(&mut tx, hid, cid, body.plan_id)
        .await?
        .ok_or_else(unavailable)?;
    let plan: CreationPlan = serde_json::from_value(saved.body).map_err(|_| unavailable())?;
    if plan.fingerprint != saved.fingerprint {
        return Err(unavailable());
    }
    selected(&connection, &plan.identity.site_id)?;
    let row = load(&mut tx, hid, cid, body.plan_id).await?;
    let unacknowledged_network = row.owns_network
        && row.network_id.is_none()
        && row.wifi_id.is_none()
        && matches!(row.stage.as_str(), "network_creating" | "network_uncertain");
    if (row.network_id.is_none() && !unacknowledged_network)
        || (row.wifi_id.is_none()
            && !matches!(
                row.stage.as_str(),
                "network_created" | "network_creating" | "network_uncertain"
            ))
    {
        return Err(ApiError::conflict("The router did not return a resource ID. Check it in UniFi before making another change"));
    }
    let store = controllers::custody(&s.controller_credentials)?;
    if store.key_id() != row.credential_key_id {
        return Err(unavailable());
    }
    let secret = store
        .unseal_wifi_key(scope(hid, cid, body.plan_id), &row.wifi_key_ciphertext)
        .map_err(|_| unavailable())?;
    let key = SecretString::from(
        std::str::from_utf8(secret.expose())
            .map_err(|_| unavailable())?
            .to_owned(),
    );
    let client = controllers::stored_session(&connection, store)?;
    plan.validate(&client, now, true)
        .map_err(controllers::controller_error)?;
    if storage::count_operations(&mut tx, hid, cid).await?
        >= storage::TARGET_MAX_OPERATIONS_PER_CONNECTION
    {
        return Err(unavailable());
    }
    let op = Uuid::new_v4();
    let reserved = storage::reserve_operation(
        &mut tx,
        &storage::NewOperation {
            id: op,
            household_id: hid,
            connection_id: cid,
            plan_id: body.plan_id,
            kind: "verify",
            request_id: body.request_id,
            request_sha256: &request_hash,
            lease_expires_at: now + chrono::Duration::seconds(90),
        },
    )
    .await?;
    if !matches!(reserved, storage::ReserveOutcome::Reserved(_)) {
        return Err(unavailable());
    }
    sqlx::query("UPDATE network_controller_creations SET operation_id=$4,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3")
        .bind(hid).bind(cid).bind(body.plan_id).bind(op).execute(&mut *tx).await?;
    tx.commit().await?;
    let observed = async {
        if unacknowledged_network {
            client
                .verify_unacknowledged_network_absent(&plan)
                .await
                .map_err(controllers::controller_error)?;
            return Ok::<_, ApiError>((None, None, true));
        }
        let network = row.network_id.as_deref().ok_or_else(unavailable)?;
        let presence = client
            .creation_resource_presence(&plan, row.network_id.as_deref(), row.wifi_id.as_deref())
            .await
            .map_err(controllers::controller_error)?;
        if (!row.owns_network || !presence.network) && !presence.wifi {
            return Ok::<_, ApiError>((None, None, true));
        }
        let network_hash = if row.owns_network {
            let hash = client
                .verify_created_network(&plan, network)
                .await
                .map_err(controllers::controller_error)?;
            if row
                .network_fingerprint
                .as_ref()
                .is_some_and(|old| old != &hash)
            {
                return Err(unavailable());
            }
            Some(hash)
        } else {
            None
        };
        let wifi_hash = if let Some(wifi) = row.wifi_id.as_deref() {
            let hash = if let Some(original) = row.wifi_fingerprint.as_deref() {
                client
                    .prepared_wifi_ownership(
                        &plan,
                        network,
                        wifi,
                        &key,
                        row.network_fingerprint.as_deref(),
                        original,
                    )
                    .await
                    .map_err(controllers::controller_error)?
                    .wifi_fingerprint()
                    .to_owned()
            } else {
                client
                    .verify_created_wifi(&plan, wifi, network, &key)
                    .await
                    .map_err(controllers::controller_error)?
            };
            if row
                .wifi_fingerprint
                .as_ref()
                .is_some_and(|old| old != &hash)
            {
                return Err(unavailable());
            }
            Some(hash)
        } else {
            None
        };
        Ok::<_, ApiError>((network_hash, wifi_hash, false))
    }
    .await;
    let _ = client.logout().await;
    let mut tx = s.db.begin().await?;
    super::db::lock_household(&mut tx, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    load(&mut tx, hid, cid, body.plan_id).await?;
    if let Ok((network, wifi, recovered)) = &observed {
        sqlx::query("UPDATE network_controller_creations SET network_fingerprint=COALESCE($5,network_fingerprint),wifi_fingerprint=COALESCE($6,wifi_fingerprint),stage=CASE WHEN $7 THEN 'recovered' WHEN $6::text IS NOT NULL THEN 'prepared' ELSE 'network_created' END,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4")
            .bind(hid).bind(cid).bind(body.plan_id).bind(op).bind(network).bind(wifi).bind(recovered).execute(&mut *tx).await?;
    } else {
        sqlx::query("UPDATE network_controller_creations SET stage=CASE WHEN stage IN ('network_creating','network_created','network_uncertain') THEN 'network_uncertain' WHEN stage IN ('wifi_creating','wifi_uncertain') THEN 'wifi_uncertain' ELSE 'uncertain' END,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4")
            .bind(hid).bind(cid).bind(body.plan_id).bind(op).execute(&mut *tx).await?;
    }
    let finished: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    storage::finalize_operation(
        &mut tx,
        hid,
        cid,
        op,
        "verify",
        if observed.as_ref().is_ok_and(|(_, _, gone)| *gone) {
            "restored_verified"
        } else if observed.is_ok() {
            "already_applied"
        } else {
            "uncertain"
        },
        Some(if observed.is_ok() {
            if unacknowledged_network {
                "unacknowledged_creation_absence_checked"
            } else {
                "known_creation_ids_checked"
            }
        } else {
            "creation_changed_or_missing"
        }),
        finished,
    )
    .await?;
    tx.commit().await?;
    let mut tx = proof.begin(&s.db, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let current = load(&mut tx, hid, cid, body.plan_id).await?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    observed?;
    Ok(Json(view(body.plan_id, &current)))
}

async fn history(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('plan_id',p.id,'created_at',p.created_at,'expires_at',p.expires_at,'wifi_name',p.body#>>'{draft,wifi,name}','stage',c.stage,'operation_id',c.operation_id,'network_id',c.network_id,'wifi_id',c.wifi_id) FROM network_controller_plans p JOIN network_controller_creations c ON c.household_id=p.household_id AND c.connection_id=p.connection_id AND c.plan_id=p.id WHERE p.household_id=$1 AND p.connection_id=$2 ORDER BY p.created_at DESC,p.id DESC LIMIT 100")
        .bind(hid).bind(cid).fetch_all(&mut *tx).await?;
    let now = proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(Json(json!({"preparations":rows,"server_as_of":now})))
}

/// Internal verification only: callers still enforce their own parent or
/// scoped family-entry authority. It exposes no key or raw controller body.
pub(super) async fn prepared_ownership(
    s: &AppState,
    hid: Uuid,
    cid: Uuid,
    pid: Uuid,
    client: &SessionClient,
) -> ApiResult<vantyr_network_unifi::session_provision_execute::PreparedWifi> {
    let (row, plan) = {
        let mut conn = s.db.acquire().await?;
        let row = load(&mut conn, hid, cid, pid).await?;
        if row.stage != "prepared" {
            return Err(unavailable());
        }
        let saved = storage::find_plan(&mut conn, hid, cid, pid)
            .await?
            .ok_or_else(unavailable)?;
        let plan: CreationPlan = serde_json::from_value(saved.body).map_err(|_| unavailable())?;
        if plan.fingerprint != saved.fingerprint
            || row.owns_network != matches!(plan.draft.network, NetworkSelection::New { .. })
        {
            return Err(unavailable());
        }
        (row, plan)
    };
    let store = controllers::custody(&s.controller_credentials)?;
    if store.key_id() != row.credential_key_id {
        return Err(unavailable());
    }
    let secret = store
        .unseal_wifi_key(scope(hid, cid, pid), &row.wifi_key_ciphertext)
        .map_err(|_| unavailable())?;
    let key = SecretString::from(
        std::str::from_utf8(secret.expose())
            .map_err(|_| unavailable())?
            .to_owned(),
    );
    let network = row.network_id.as_deref().ok_or_else(unavailable)?;
    let wifi = row.wifi_id.as_deref().ok_or_else(unavailable)?;
    let transition = super::controller_enterprise_setup::applied_creation_transition(
        s, hid, cid, pid, network, wifi,
    )
    .await?;
    let result = if let Some((enterprise, journal)) = transition {
        client
            .prepared_wifi_ownership_after_enterprise(
                &plan,
                network,
                wifi,
                &key,
                row.network_fingerprint.as_deref(),
                row.wifi_fingerprint.as_deref().ok_or_else(unavailable)?,
                &enterprise,
                &journal,
            )
            .await
    } else {
        client
            .prepared_wifi_ownership(
                &plan,
                row.network_id.as_deref().ok_or_else(unavailable)?,
                row.wifi_id.as_deref().ok_or_else(unavailable)?,
                &key,
                row.network_fingerprint.as_deref(),
                row.wifi_fingerprint.as_deref().ok_or_else(unavailable)?,
            )
            .await
    };
    result.map_err(|error| match error {
        vantyr_network_unifi::Error::StalePlan => {
            ApiError::conflict("Wi-Fi settings changed; review them again")
        }
        error => controllers::controller_error(error),
    })
}

pub(super) async fn ensure_selected(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
    pid: Uuid,
    network: &str,
) -> ApiResult<()> {
    let row = load(conn, hid, cid, pid).await?;
    if row.stage != "prepared"
        || row.network_id.as_deref() != Some(network)
        || row.wifi_id.is_none()
        || row.wifi_fingerprint.is_none()
    {
        return Err(unavailable());
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectPrepared {
    plan_id: Uuid,
    expected_connection_revision: i64,
    expected_scope_revision: i64,
    approved: bool,
}
async fn select_prepared(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<SelectPrepared>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    if !body.approved || body.plan_id.is_nil() || body.expected_scope_revision < 0 {
        return Err(ApiError::bad_request("Confirm the prepared Home Wi-Fi"));
    }
    let mut tx = proof.begin(&s.db, hid).await?;
    let row = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    if row.revision != body.expected_connection_revision {
        return Err(unavailable());
    }
    tx.commit().await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let owned = prepared_ownership(&s, hid, cid, body.plan_id, &client).await;
    let _ = client.logout().await;
    let owned = owned?;
    let candidate = super::home_network_scope::prepared_candidate(
        cid,
        row.revision,
        owned.site(),
        body.plan_id,
        owned.phone_network(),
    );
    let saved = super::home_network_scope::save_selection(
        &s,
        &proof,
        hid,
        super::home_network_scope::Selection {
            connection_id: cid,
            site_id: owned.site().into(),
            connection_revision: row.revision,
            expected_scope_revision: body.expected_scope_revision,
        },
        candidate,
    )
    .await?;
    Ok(Json(json!({"scope":saved})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    expected_scope_revision: i64,
}
// ZXing Wi-Fi payload grammar: github.com/zxing/zxing/wiki/Barcode-Contents.
fn wifi_qr_value(value: &str) -> String {
    let mut result = String::new();
    for c in value.chars() {
        if matches!(c, '\\' | ';' | ',' | '"' | ':') {
            result.push('\\');
        }
        result.push(c);
    }
    result
}
async fn join(
    Path((hid, cid, pid)): Path<(Uuid, Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Join>,
) -> ApiResult<impl axum::response::IntoResponse> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let connection = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let saved = super::controller_portal::scope(&mut tx, hid, cid).await?;
    if saved.revision != body.expected_scope_revision
        || saved.connection_revision != connection.revision
        || saved.network.creation_plan_id != Some(pid)
    {
        return Err(unavailable());
    }
    ensure_selected(&mut tx, hid, cid, pid, &saved.network.network_id).await?;
    let value:Option<Value>=sqlx::query_scalar("SELECT p.body FROM network_controller_operations o JOIN network_controller_plans p ON p.id=o.plan_id AND p.household_id=o.household_id AND p.connection_id=o.connection_id WHERE o.household_id=$1 AND o.connection_id=$2 AND p.body#>>'{identity,api_doc_version}'=$3 AND p.body#>>'{identity,site_id}'=$4 AND o.kind='apply' AND o.state IN ('running','uncertain','applied_verified','already_applied') ORDER BY o.started_at DESC,o.id DESC LIMIT 1")
        .bind(hid).bind(cid).bind(vantyr_network_unifi::session_portal::CREATED_CONTRACT).bind(&saved.site_id).fetch_optional(&mut *tx).await?;
    let plan: vantyr_network_unifi::SetupPlan =
        serde_json::from_value(value.ok_or_else(unavailable)?).map_err(|_| unavailable())?;
    tx.commit().await?;
    let _permit = controllers::controller_io()?;
    let client = controllers::stored_session(
        &connection,
        controllers::custody(&s.controller_credentials)?,
    )?;
    let verified = async {
        let owned = prepared_ownership(&s, hid, cid, pid, &client).await?;
        let (_, _, target) = super::controller_portal::target(&s, hid).await?;
        let ready = super::controller_portal::reviewed_readiness(
            &s,
            hid,
            &saved,
            owned.wifi_id(),
            &client,
            &plan,
        )
        .await?;
        if !owned.enabled()
            || !vantyr_network_unifi::session_portal::matches_prepared_wifi(&plan, &owned)
            || !vantyr_network_unifi::session_portal::scope_matches(&plan, saved.revision)
            || !vantyr_network_unifi::session_portal::target_matches(&plan, &target)
            || !ready.local_bootstrap_reachable
            || !ready.family_signin_ready
            || !ready.provider_preauthorization_ready
            || !ready.authority_closure_ready
            || vantyr_network_unifi::session_portal::PortalExecutor::new(&client)
                .verify(&plan, Utc::now())
                .await
                .map_err(controllers::controller_error)?
                .state
                != vantyr_network_unifi::RemoteState::AlreadyApplied
        {
            return Err(ApiError::conflict(
                "Check family sign-in before sharing this Wi-Fi",
            ));
        }
        Ok::<_, ApiError>(owned.ssid().to_owned())
    }
    .await;
    let _ = client.logout().await;
    let ssid = verified?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let current = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(unavailable)?;
    let fresh = super::controller_portal::scope(&mut tx, hid, cid).await?;
    controllers::require_idle(&mut tx, hid, cid).await?;
    if current.revision != connection.revision
        || fresh.revision != saved.revision
        || fresh.network.creation_plan_id != Some(pid)
    {
        return Err(unavailable());
    }
    ensure_selected(&mut tx, hid, cid, pid, &fresh.network.network_id).await?;
    let row = load(&mut tx, hid, cid, pid).await?;
    let store = controllers::custody(&s.controller_credentials)?;
    if store.key_id() != row.credential_key_id {
        return Err(unavailable());
    }
    let secret = store
        .unseal_wifi_key(scope(hid, cid, pid), &row.wifi_key_ciphertext)
        .map_err(|_| unavailable())?;
    let password = std::str::from_utf8(secret.expose()).map_err(|_| unavailable())?;
    let payload = format!(
        "WIFI:T:WPA;S:{};P:{};H:false;;",
        wifi_qr_value(&ssid),
        wifi_qr_value(password)
    );
    let qr = qrcode::QrCode::new(payload.as_bytes()).map_err(|_| unavailable())?;
    let svg = qr
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(256, 256)
        .quiet_zone(true)
        .build();
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok((
        [
            ("cache-control", "private, no-store"),
            ("pragma", "no-cache"),
            ("referrer-policy", "no-referrer"),
        ],
        Json(
            json!({"ssid":ssid,"passphrase":password,"join_qr_svg_base64":base64::engine::general_purpose::STANDARD.encode(svg),"clear_after_seconds":60}),
        ),
    ))
}

pub(super) async fn unrecovered(conn: &mut PgConnection, hid: Uuid, cid: Uuid) -> ApiResult<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_controller_creations WHERE household_id=$1 AND connection_id=$2 AND stage NOT IN ('preview','recovered'))")
        .bind(hid).bind(cid).fetch_one(conn).await?)
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/{pid}/join",
            post(join),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/select",
            post(select_prepared),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/plans",
            get(history),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/choices",
            post(choices),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/preview",
            post(preview),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/prepare",
            post(apply),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/check",
            post(check),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/provisioning/{pid}",
            get(status),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
}
