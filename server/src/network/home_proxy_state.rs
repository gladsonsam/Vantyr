//! One coherent, hash-only home generation assembled from accepted DNS state
//! and current device authorization. No listener, timer, trust install or UI.
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use crate::error::{ApiError, ApiResult};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
use vantyr_network_dns::bundle::Bundle;
use vantyr_network_policy::Policy;
use vantyr_network_proxy::{
    AuthoritativeCredential, AuthoritySnapshot, CredentialStore, HouseholdKind,
};
use vantyr_network_runtime::Persistable;

pub(super) struct Transport {
    pub bind: vantyr_network_proxy::BindConfig,
    pub tls: Option<vantyr_network_proxy::ingress_tls::ListenerTlsConfig>,
    pub dns_server: std::net::SocketAddr,
}

pub(super) struct Prepared {
    /// Settings and exact credential cohort, excluding rolling receipt clocks.
    pub fingerprint: [u8; 32],
    pub config: vantyr_network_proxy::Config,
    pub filter: Option<Arc<vantyr_network_filter::FilterSnapshot>>,
    pub authority: AuthoritySnapshot,
    pub source_generation: u64,
    pub filter_generation: u64,
    pub source_config_version: Option<u64>,
    pub source_household_id: Uuid,
}

fn source_policy(source: &Bundle, home: Uuid) -> ApiResult<Policy> {
    source
        .check()
        .map_err(|_| ApiError::conflict("Saved DNS settings are not valid"))?;
    let mut policy = source.policy.clone();
    if policy.household_id != home {
        // A previously standalone local installation can have another durable
        // namespace. Only identity-free local settings may be projected into
        // its explicitly adopted Home. Never rewrite a published policy or
        // discard person/device scopes to make a different home fit.
        if source.config.published_policy.is_some()
            || !source.config.devices.is_empty()
            || !policy.person_rules.is_empty()
            || !policy.exceptions.is_empty()
            || policy.device_profile_assignments.is_some()
        {
            return Err(ApiError::conflict(
                "DNS device settings need a scoped migration",
            ));
        }
        policy.household_id = home;
    }
    Ok(policy)
}

/// The owning in-process service supplies the Home bound by its private
/// installation intent. This is not an alternative remotely callable worker
/// authorization API. No dashboard session is made into a person session.
pub(super) async fn prepare(
    pool: &PgPool,
    home: Uuid,
    source: &Bundle,
    transport: &Transport,
) -> ApiResult<Option<Prepared>> {
    let policy = source_policy(source, home)?;
    let filter = source
        .compile_filter()
        .map_err(|_| ApiError::conflict("Saved blocking lists cannot be applied"))?;
    let mut tx = pool.begin().await?;
    super::db::lock_household(&mut tx, home).await?;
    let rows = super::home_proxy::worker_credentials(
        &mut tx,
        home,
        vantyr_network_proxy::config::MAX_DEVICES as i64,
    )
    .await?;
    if rows.len() > vantyr_network_proxy::config::MAX_DEVICES {
        return Err(ApiError::conflict("Too many protected devices"));
    }
    if rows.is_empty() {
        tx.commit().await?;
        return Ok(None);
    }
    if rows.len() > vantyr_network_proxy::inspection::config::MAX_ENABLED_CLIENT_IDS {
        return Err(ApiError::conflict("Too many devices for web inspection"));
    }
    let cohort: Vec<_> = rows
        .iter()
        .map(|row| {
            json!([
                row.id,
                row.household_id,
                row.device_id,
                row.secret_hash,
                row.binding_generation,
                row.household_kind,
                row.scopes,
                row.issued_at,
                row.expires_at,
                row.revoked_at,
            ])
        })
        .collect();
    let ids: Vec<_> = rows.iter().map(|row| row.device_id).collect();
    let devices: Vec<super::dto::Device> = sqlx::query_as(
        "SELECT id, household_id, canonical_key, label, device_type, shared, created_at, updated_at FROM network_devices WHERE household_id=$1 AND id=ANY($2) ORDER BY id"
    ).bind(home).bind(&ids).fetch_all(&mut *tx).await?;
    if devices.len() != ids.len() {
        return Err(ApiError::conflict("Protected device inventory changed"));
    }
    let mut configured = Vec::with_capacity(devices.len());
    for device in devices {
        let kind = super::home_proxy::device_kind(&device.device_type)
            .ok_or_else(|| ApiError::conflict("Device type does not support web protection"))?;
        let default_profile = source
            .config
            .devices
            .iter()
            .find(|row| row.id == device.id.to_string())
            .map(|row| row.default_profile.as_str())
            .unwrap_or(&source.config.default_device_profile);
        configured.push(json!({"id":device.id,"label":device.label,"kind":kind,
            "shared":device.shared,"default_profile":default_profile}));
    }
    let profiles: BTreeMap<_, Vec<vantyr_network_proxy::RuleSpec>> = policy
        .device_profiles
        .keys()
        .map(|key| (key.clone(), Vec::new()))
        .collect();
    let config_value = json!({
        "household_id":home,"policy_revision":policy.revision,"timezone":policy.timezone,
        "stale_after_secs":policy.stale_after_secs,"client_auth":"central",
        "bind":transport.bind,"transport_tls":transport.tls,"dns_server":transport.dns_server,
        "egress_mode":"public_web","profiles":profiles,"devices":configured,
        "default_device_profile":source.config.default_device_profile,
    });
    let fingerprint: [u8; 32] = Sha256::digest(
        serde_json::to_vec(&json!([
            config_value,
            policy,
            cohort,
            source.filter_generation(),
            source.config.filter,
            source
                .management
                .as_ref()
                .map(|state| (state.config_version, &state.config)),
            source.policy.household_id
        ]))
        .map_err(|_| ApiError::conflict("Saved web settings cannot be compared"))?,
    )
    .into();
    let config: vantyr_network_proxy::Config = serde_json::from_value(config_value)
        .map_err(|_| ApiError::conflict("Saved web settings cannot be composed"))?;
    let config = config
        .with_saved_policy(policy)
        .map_err(|_| ApiError::conflict("Saved web settings are not supported"))?;
    let mut credentials = Vec::with_capacity(rows.len());
    for row in rows {
        credentials.push(AuthoritativeCredential {
            id: row.id,
            household_id: row.household_id,
            device_id: row.device_id,
            secret_hash: row.secret_hash,
            binding_generation: u64::try_from(row.binding_generation)
                .map_err(|_| ApiError::conflict("Invalid device authorization generation"))?,
            household_kind: match row.household_kind.as_str() {
                "shared" => HouseholdKind::Shared,
                "personal" => HouseholdKind::Personal,
                _ => return Err(ApiError::conflict("Invalid device authorization kind")),
            },
            scopes: row.scopes,
            issued_at: row.issued_at,
            expires_at: row.expires_at,
            revoked_at: row.revoked_at,
        });
    }
    let store = Arc::new(CredentialStore::new());
    store
        .load_authoritative(credentials)
        .map_err(|_| ApiError::conflict("Device authorization is not valid"))?;
    tx.commit().await?;
    Ok(Some(Prepared {
        fingerprint,
        config,
        filter,
        authority: AuthoritySnapshot::new(store, Arc::new(Vec::new()), Duration::from_secs(10)),
        source_generation: source.generation(),
        filter_generation: source.filter_generation(),
        source_config_version: source.management.as_ref().map(|state| state.config_version),
        source_household_id: source.policy.household_id,
    }))
}
