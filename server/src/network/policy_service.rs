//! Atomic transitions for versioned policy, desired assignment and scoped
//! worker retrieval.
//!
//! Publishing and rollback take the household lock, allocate a strictly
//! increasing revision, INSERT an immutable row and prune only unpinned old
//! rows. Both are SAVED PROPOSALS: no applied/enforced state and no ack path
//! exists here. Worker retrieval uses the same household -> gateway -> cred
//! lock order as heartbeats and never returns a token-bearing payload.

use std::collections::BTreeSet;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use sqlx::{Connection, PgPool};
use uuid::Uuid;
use vantyr_network_policy::Policy;

use crate::error::{ApiError, ApiResult};

use super::gateway_db;
#[cfg(test)]
use super::policy_dto::build_policy;
use super::policy_dto::{
    canonical_bytes, digest, valid_revision, validate_device_profile_assignments, DesiredPolicy,
    DesiredPolicyBody, PolicyDraft, PolicyReadResponse, PublishResponse, RollbackBody,
    POLICY_SCHEMA_VERSION,
};
use super::policy_stored::decode_stored_policy;
use super::{authz, db, gateway_auth, policy_db, policy_dto};

/// Recheck management authority after acquiring the household lock: an HTTP
/// guard can become stale while queued behind an administrator revocation.
async fn require_admin_on_conn(
    conn: &mut sqlx::PgConnection,
    household_id: Uuid,
    actor: Uuid,
) -> ApiResult<()> {
    if authz::has_grant_on_conn(conn, actor, household_id, authz::NetworkGrant::Admin).await? {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

fn worker_auth_error() -> ApiError {
    ApiError::Status(
        StatusCode::UNAUTHORIZED,
        "invalid gateway credential".to_string(),
    )
}

fn scoped_not_found() -> ApiError {
    ApiError::not_found("gateway not found in this household")
}

/// Deletion guard called inside the existing household-locked transaction.
/// Check every current/desired-pinned body before trusting any assignment key;
/// corrupted or partly decoded JSON must never look like an unassigned device.
/// Stream one bounded policy body at a time rather than buffering all pins.
#[derive(Clone, Copy)]
enum PolicyInventorySubject {
    Device(Uuid),
    Person(Uuid),
}

/// Refusal bound for stored current/desired references, not a gateway limit.
/// Runtime assignment must remain unavailable until its explicit reduction
/// path and this bound have passed the paired authority/storage gates.
pub(super) const MAX_REFERENCED_POLICY_REVISIONS: usize = 256;

/// Called only in a household-locked transaction. Expired runtime intent still
/// pins its immutable policy until an administrator explicitly unpins it.
/// Keep only revision coordinates; each caller loads one bounded body at a time.
async fn referenced_policy_revisions_on_conn(
    conn: &mut sqlx::PgConnection,
    household_id: Uuid,
) -> ApiResult<Vec<i64>> {
    if !conn.is_in_transaction() {
        return Err(ApiError::conflict(
            "policy references require a transaction",
        ));
    }
    let revisions = sqlx::query_scalar::<_, i64>(
        "SELECT p.revision FROM network_policies p WHERE p.household_id = $1 \
         AND (p.revision = (SELECT MAX(revision) FROM network_policies WHERE household_id = $1) \
              OR EXISTS (SELECT 1 FROM network_gateway_desired_policy d \
                         WHERE d.household_id = $1 AND d.revision = p.revision) \
              OR EXISTS (SELECT 1 FROM network_proxy_runtime_desired r \
                         WHERE r.household_id = $1 AND r.policy_revision = p.revision)) \
         ORDER BY p.revision LIMIT $2",
    )
    .bind(household_id)
    .bind((MAX_REFERENCED_POLICY_REVISIONS + 1) as i64)
    .fetch_all(&mut *conn)
    .await?;
    if revisions.len() > MAX_REFERENCED_POLICY_REVISIONS {
        return Err(ApiError::conflict("policy reference set exceeds its bound"));
    }
    Ok(revisions)
}

pub(super) async fn require_device_unreferenced_in_policies_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    device_id: Uuid,
) -> ApiResult<()> {
    require_inventory_unreferenced_in_policies_on_conn(
        tx,
        household_id,
        PolicyInventorySubject::Device(device_id),
    )
    .await
}

pub(super) async fn require_person_unreferenced_in_policies_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    person_id: Uuid,
) -> ApiResult<()> {
    require_inventory_unreferenced_in_policies_on_conn(
        tx,
        household_id,
        PolicyInventorySubject::Person(person_id),
    )
    .await
}

async fn require_inventory_unreferenced_in_policies_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    subject: PolicyInventorySubject,
) -> ApiResult<()> {
    let revisions = referenced_policy_revisions_on_conn(tx, household_id).await?;
    let mut referenced = false;
    for revision in revisions {
        let policy = load_stored_policy_on_conn(tx, household_id, revision).await?;
        referenced |= match subject {
            PolicyInventorySubject::Device(device_id) => {
                policy.device_profile_assignments.as_ref()
                    .is_some_and(|assignments| assignments.by_device.contains_key(&device_id))
                    || policy.exceptions.iter().any(|exception| match &exception.scope {
                        vantyr_network_policy::ExceptionScope::Device(id) => *id == device_id,
                        vantyr_network_policy::ExceptionScope::DeviceAction { device_id: id, .. } => *id == device_id,
                        vantyr_network_policy::ExceptionScope::Person(_) => false,
                    })
            }
            PolicyInventorySubject::Person(person_id) => {
                policy.person_rules.contains_key(&person_id)
                    || policy.exceptions.iter().any(|exception| exception.approver == person_id
                        || matches!(&exception.scope, vantyr_network_policy::ExceptionScope::Person(id) if *id == person_id))
            }
        };
    }
    if referenced {
        let reason = match subject {
            PolicyInventorySubject::Device(_) => "device has current or desired policy references; detach or unassign and update desired policies first",
            PolicyInventorySubject::Person(_) => "person has current or desired policy references; detach or remove rules and update desired policies first",
        };
        return Err(ApiError::conflict(reason));
    }
    Ok(())
}

/// Is the current head revision server-managed? Read under the caller's
/// household lock so the transition decision sees the same snapshot as CAS.
/// A missing or malformed head is a conflict, never a silent legacy fallback.
async fn current_policy_shape_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    current: i64,
) -> ApiResult<Option<Policy>> {
    if current <= 0 {
        return Ok(None);
    }
    let Some((stored, schema_version, published_at, checksum)) =
        policy_db::policy_body_on_conn(&mut *tx, household_id, current).await?
    else {
        return Err(ApiError::conflict("current policy revision vanished"));
    };
    let policy = decode_stored_policy(
        &stored,
        schema_version,
        published_at,
        &checksum,
        household_id,
        current,
    )?;
    Ok(Some(policy))
}

/// Collect every policy state this transaction inspects before consuming a
/// single ordered origin plan. Desired bodies can be streamed: only bounded
/// immutable ledger coordinates and selected origin ids are retained.
async fn prepare_origin_plan(
    conn: &mut sqlx::PgConnection,
    household_id: Uuid,
    policies: &[&Policy],
    include_all_desired: bool,
) -> ApiResult<super::policy_approvals_service::TransactionOriginPlan> {
    let mut plan =
        super::policy_approvals_service::TransactionOriginPlan::new(conn, household_id, None)
            .await?;
    for policy in policies {
        plan.include_policy(policy)?;
    }
    if include_all_desired {
        let revisions = referenced_policy_revisions_on_conn(conn, household_id).await?;
        for revision in revisions {
            let policy = load_stored_policy_on_conn(conn, household_id, revision).await?;
            plan.include_policy(&policy)?;
        }
    }
    Ok(plan)
}

async fn load_stored_policy_on_conn(
    conn: &mut sqlx::PgConnection,
    household_id: Uuid,
    revision: i64,
) -> ApiResult<Policy> {
    let (bytes, schema, published, checksum) =
        policy_db::policy_body_on_conn(conn, household_id, revision)
            .await?
            .ok_or_else(|| ApiError::not_found("policy revision not found in this household"))?;
    decode_stored_policy(&bytes, schema, published, &checksum, household_id, revision)
}

/// A prepared runtime reference is not authority. Its complete origin plan
/// must be consumed before gateway/credential/ledger rows are locked.
pub(super) struct PreparedRuntimePolicy {
    household_id: Uuid,
    revision: i64,
    body_sha256: String,
    policy: Policy,
    transaction_id: i64,
    plan: super::policy_approvals_service::TransactionOriginPlan,
}

pub(super) struct LockedRuntimePolicy {
    household_id: Uuid,
    revision: i64,
    body_sha256: String,
    policy: Policy,
    transaction_id: i64,
    locks: super::policy_approvals_service::TransactionOriginLocks,
}

/// Private construction; no Deserialize/Clone or caller-supplied proof fields.
/// This is policy authority only, not worker credential or listener authority.
pub(super) struct ValidatedRuntimePolicy {
    policy: Policy,
    body_sha256: String,
    original_published_at: DateTime<Utc>,
    authority_valid_until: DateTime<Utc>,
}

async fn require_runtime_transaction(
    conn: &mut sqlx::PgConnection,
    expected: i64,
) -> ApiResult<()> {
    if !conn.is_in_transaction()
        || sqlx::query_scalar::<_, i64>("SELECT txid_current()")
            .fetch_one(&mut *conn)
            .await?
            != expected
    {
        return Err(ApiError::conflict(
            "runtime policy proof belongs to a different transaction",
        ));
    }
    Ok(())
}

/// Caller holds the household lock and has completed any publisher-account
/// existence lock. This selects immutable bytes only; it creates no pin or lease.
pub(super) async fn prepare_runtime_policy_on_conn(
    conn: &mut sqlx::PgConnection,
    household_id: Uuid,
    revision: i64,
    expected_sha256: &str,
) -> ApiResult<PreparedRuntimePolicy> {
    if !conn.is_in_transaction() || household_id.is_nil() || revision <= 0 {
        return Err(ApiError::conflict(
            "runtime policy reference is unavailable",
        ));
    }
    let transaction_id = sqlx::query_scalar::<_, i64>("SELECT txid_current()")
        .fetch_one(&mut *conn)
        .await?;
    let policy = load_stored_policy_on_conn(conn, household_id, revision).await?;
    let body_sha256 = digest(&canonical_bytes(&policy)?);
    if body_sha256 != expected_sha256 {
        return Err(ApiError::conflict(
            "runtime policy digest differs from the stored policy",
        ));
    }
    let plan = prepare_origin_plan(conn, household_id, &[&policy], true).await?;
    Ok(PreparedRuntimePolicy {
        household_id,
        revision,
        body_sha256,
        policy,
        transaction_id,
        plan,
    })
}

impl PreparedRuntimePolicy {
    pub(super) async fn lock_origins_on_conn(
        self,
        conn: &mut sqlx::PgConnection,
        now: DateTime<Utc>,
    ) -> ApiResult<LockedRuntimePolicy> {
        require_runtime_transaction(conn, self.transaction_id).await?;
        let locks = self.plan.lock(conn, now).await?;
        Ok(LockedRuntimePolicy {
            household_id: self.household_id,
            revision: self.revision,
            body_sha256: self.body_sha256,
            policy: self.policy,
            transaction_id: self.transaction_id,
            locks,
        })
    }
}

impl LockedRuntimePolicy {
    /// Invoke after scoped worker/desired/epoch checks, and again after the
    /// final write which may wait. `authority_cap` is server-derived, never a
    /// request field. No service or endpoint calls this precursor yet.
    pub(super) async fn validate_delivery_on_conn(
        &self,
        conn: &mut sqlx::PgConnection,
        now: DateTime<Utc>,
        authority_cap: DateTime<Utc>,
    ) -> ApiResult<ValidatedRuntimePolicy> {
        require_runtime_transaction(conn, self.transaction_id).await?;
        if self.policy.household_id != self.household_id
            || self.policy.revision != self.revision as u64
            || digest(&canonical_bytes(&self.policy)?) != self.body_sha256
        {
            return Err(ApiError::conflict(
                "runtime policy proof differs from its reference",
            ));
        }
        let now = super::policy_approvals_service::fresh_clock(conn, now).await?;
        super::policy_approvals_service::validate_references_on_conn(
            conn,
            &self.policy,
            &self.locks,
            now,
        )
        .await?;
        let now = super::policy_approvals_service::fresh_clock(conn, now).await?;
        super::policy_approvals_service::validate_survivor_time_on_conn(conn, &self.policy, now)
            .await?;
        let now = super::policy_approvals_service::fresh_clock(conn, now).await?;
        let stale_secs = i64::try_from(self.policy.stale_after_secs)
            .map_err(|_| ApiError::conflict("runtime policy time is out of range"))?;
        let stale = chrono::Duration::try_seconds(stale_secs)
            .ok_or_else(|| ApiError::conflict("runtime policy time is out of range"))?;
        let horizon = self
            .policy
            .published_at
            .checked_add_signed(stale)
            .ok_or_else(|| ApiError::conflict("runtime policy time is out of range"))?;
        let authority_valid_until = self
            .policy
            .exceptions
            .iter()
            .fold(authority_cap.min(horizon), |expiry, exception| {
                expiry.min(exception.expires_at)
            });
        if authority_valid_until <= now {
            return Err(ApiError::conflict("runtime policy authority expired"));
        }
        Ok(ValidatedRuntimePolicy {
            policy: self.policy.clone(),
            body_sha256: self.body_sha256.clone(),
            original_published_at: self.policy.published_at,
            authority_valid_until,
        })
    }
}

impl ValidatedRuntimePolicy {
    /// Internal wire attachment parts; not an applied/credential/stop proof.
    pub(super) fn into_parts(self) -> (Policy, String, DateTime<Utc>, DateTime<Utc>) {
        (
            self.policy,
            self.body_sha256,
            self.original_published_at,
            self.authority_valid_until,
        )
    }
}

fn check_worker_credential(
    credential: &gateway_db::AuthCredential,
    secret: &str,
    now: DateTime<Utc>,
) -> ApiResult<()> {
    if !gateway_auth::verify_secret(secret, &credential.secret_hash)
        || credential.revoked_at.is_some()
        || credential.gateway_revoked_at.is_some()
        || !credential.gateway_enabled
        || credential.expires_at <= now
        || credential.audience != gateway_auth::AUDIENCE
        || !credential
            .allowed_commands
            .iter()
            .any(|command| command == gateway_auth::COMMAND_READ_POLICY)
    {
        return Err(worker_auth_error());
    }
    Ok(())
}

fn has_protected_layers(policy: &Policy) -> bool {
    use vantyr_network_policy::RuleMatcher;
    !policy.person_rules.is_empty()
        || !policy.exceptions.is_empty()
        || policy
            .baseline
            .iter()
            .chain(policy.device_profiles.values().flatten())
            .chain(policy.person_rules.values().flatten())
            .chain(
                policy
                    .exceptions
                    .iter()
                    .flat_map(|exception| &exception.rules),
            )
            .any(|rule| {
                matches!(
                    rule.matcher,
                    RuleMatcher::HttpPathExact { .. } | RuleMatcher::HttpPathPrefix { .. }
                )
            })
}

fn require_protected_layer_cas(
    current: Option<&Policy>,
    candidate: &Policy,
    expected_revision: Option<u64>,
) -> ApiResult<()> {
    if expected_revision.is_some_and(|revision| !valid_revision(revision)) {
        return Err(ApiError::bad_request(
            "expected_revision is outside its bound",
        ));
    }
    let revision = current.map_or(0, |policy| policy.revision);
    if let Some(expected) = expected_revision {
        if expected != revision {
            return Err(ApiError::conflict("expected revision is stale"));
        }
    }
    if revision > 0
        && (current.is_some_and(has_protected_layers) || has_protected_layers(candidate))
        && expected_revision != Some(revision)
    {
        return Err(ApiError::conflict(
            "expected_revision is required for protected policy layers",
        ));
    }
    Ok(())
}

/// Generic publication may edit permanent person rules explicitly but cannot
/// mint, detach, reorder or rewrite exception grants. Only the dedicated
/// approval operations change the exact current exception list.
pub(super) fn enforce_protected_layer_transition(
    current: Option<&Policy>,
    candidate: &Policy,
    person_rules_present: bool,
    exceptions_present: bool,
    expected_revision: Option<u64>,
) -> ApiResult<()> {
    require_protected_layer_cas(current, candidate, expected_revision)?;
    if current.is_some_and(|policy| !policy.person_rules.is_empty()) && !person_rules_present {
        return Err(ApiError::conflict(
            "person_rules must be explicitly carried or cleared",
        ));
    }
    if current.is_some_and(|policy| !policy.exceptions.is_empty()) && !exceptions_present {
        return Err(ApiError::conflict(
            "exceptions must carry the exact current approvals; use approve, revoke or detach",
        ));
    }
    let unchanged_exceptions = match current {
        Some(policy) => policy.exceptions == candidate.exceptions,
        None => candidate.exceptions.is_empty(),
    };
    if !unchanged_exceptions {
        return Err(ApiError::conflict(
            "generic publication cannot change exceptions; use dedicated approve, revoke or detach",
        ));
    }
    Ok(())
}

/// A selected historical body is preserved whole. It may carry additional
/// still-authorized historical approvals, but cannot drop or change a current
/// approval. Every selected reference still requires separate ledger proof.
pub(super) fn enforce_historical_exception_transition(
    current: &Policy,
    source: &Policy,
    expected_revision: Option<u64>,
) -> ApiResult<()> {
    require_protected_layer_cas(Some(current), source, expected_revision)?;
    if current
        .exceptions
        .iter()
        .any(|exception| !source.exceptions.contains(exception))
    {
        return Err(ApiError::conflict("selected source drops current exception approvals; use dedicated revoke or detach first"));
    }
    Ok(())
}

/// State machine for managed assignments across publish and rollback.
/// `None -> None` keeps the old token-optional behaviour. Enabling, editing or
/// unassigning under a managed state needs an explicit matching CAS token.
/// A managed head can never silently drop back to local profile selection.
fn enforce_assignment_transition(
    current: i64,
    current_managed: bool,
    incoming_managed: bool,
    expected_revision: Option<u64>,
) -> ApiResult<()> {
    if current_managed && !incoming_managed {
        return Err(ApiError::conflict(
            "managed device-profile assignments cannot be disabled by omission or rollback",
        ));
    }
    if current > 0 && (current_managed || incoming_managed) {
        let Some(expected) = expected_revision else {
            return Err(ApiError::conflict(
                "expected_revision is required when device-profile assignments are present",
            ));
        };
        if expected as i64 != current {
            return Err(ApiError::conflict("expected revision is stale"));
        }
        return Ok(());
    }
    if let Some(expected) = expected_revision {
        if expected as i64 != current {
            return Err(ApiError::conflict("expected revision is stale"));
        }
    }
    Ok(())
}

/// Inventory membership for every managed device, checked inside the locked
/// transaction so CAS and the target check see the same household snapshot.
/// Runtime SQL is used instead of an offline `query!` macro so this slice needs
/// no new `.sqlx` metadata.
pub(super) async fn validate_assignment_devices_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    policy: &Policy,
) -> ApiResult<()> {
    let Some(assignments) = policy.device_profile_assignments.as_ref() else {
        return Ok(());
    };
    if assignments.by_device.is_empty() {
        return Ok(());
    }
    let device_ids: Vec<Uuid> = assignments.by_device.keys().copied().collect();
    let found = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*)::bigint FROM network_devices WHERE household_id = $1 AND id = ANY($2::uuid[])",
    )
    .bind(household_id)
    .bind(&device_ids)
    .fetch_one(&mut *tx)
    .await?;
    if found != device_ids.len() as i64 {
        return Err(ApiError::bad_request(
            "device profile assignment target is not in this household inventory",
        ));
    }
    Ok(())
}

/// Save a new policy revision. The household comes from the path; revision and
/// published_at are server-assigned. A stale `expected_revision` yields 409;
/// once managed assignments are on either side a matching token is mandatory,
/// while legacy `None -> None` clients keep the old token-optional behaviour.
pub async fn publish(
    pool: &PgPool,
    actor: Uuid,
    household_id: Uuid,
    draft: PolicyDraft,
    now: DateTime<Utc>,
) -> ApiResult<PublishResponse> {
    // Capture the concurrency token before the draft is consumed. Revision 1
    // here is only a validation probe; the stored revision is allocated under
    // the household lock. The token is never accepted as a revision to store.
    let expected_revision = draft.expected_revision;
    let person_rules_present = draft.person_rules.is_present();
    let exceptions_present = draft.exceptions.is_present();
    let incoming_managed = draft.device_profile_assignments.is_some();

    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, household_id).await?;
    // Existence only; keep the exact publisher alive before origin/downstream locks.
    crate::auth::users::db::users::live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    require_admin_on_conn(&mut tx, household_id, actor).await?;
    let current = policy_db::current_revision_on_conn(&mut tx, household_id).await?;
    let head = current_policy_shape_on_conn(&mut tx, household_id, current).await?;
    // Typed request data is only a planning candidate. It is never persisted or
    // returned until the transaction-bound origin proof, exact carry/CAS and
    // inventory/ledger checks below authorize structural reconstruction.
    let mut policy = Policy {
        household_id,
        revision: 1,
        baseline: draft.baseline,
        device_profiles: draft.device_profiles,
        person_rules: draft.person_rules.into_value().unwrap_or_default(),
        exceptions: draft.exceptions.into_value().unwrap_or_default(),
        default_effect: draft.default_effect,
        timezone: draft.timezone,
        stale_after_secs: draft.stale_after_secs,
        event_retention_secs: draft.event_retention_secs,
        published_at: now,
        device_profile_assignments: draft.device_profile_assignments,
    };
    enforce_protected_layer_transition(
        head.as_ref(),
        &policy,
        person_rules_present,
        exceptions_present,
        expected_revision,
    )?;
    let current_managed = head
        .as_ref()
        .is_some_and(|policy| policy.device_profile_assignments.is_some());
    enforce_assignment_transition(
        current,
        current_managed,
        incoming_managed,
        expected_revision,
    )?;
    let revision = current
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("policy revision counter exhausted"))?;
    policy.revision = revision as u64;
    let mut participants = vec![&policy];
    if let Some(head) = &head {
        participants.push(head);
    }
    let plan = prepare_origin_plan(&mut tx, household_id, &participants, true).await?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    let locks = plan.lock(&mut tx, now).await?;
    // This check proves the private origin token belongs to THIS transaction,
    // validates every subject/profile target and every exact immutable ledger
    // grant under held origin/downstream locks. Generic drafts cannot mint or
    // detach an exception: the exact-current transition already ran above.
    super::policy_approvals_service::validate_references_on_conn(&mut tx, &policy, &locks, now)
        .await?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    policy = policy_dto::build_authorized_policy(
        PolicyDraft {
            baseline: policy.baseline,
            device_profiles: policy.device_profiles,
            person_rules: policy_dto::PolicyField::present(policy.person_rules),
            exceptions: policy_dto::PolicyField::present(policy.exceptions),
            default_effect: policy.default_effect,
            timezone: policy.timezone,
            stale_after_secs: policy.stale_after_secs,
            event_retention_secs: policy.event_retention_secs,
            expected_revision,
            device_profile_assignments: policy.device_profile_assignments,
        },
        household_id,
        revision as u64,
        now,
    )?;
    let bytes = canonical_bytes(&policy)?;
    if bytes.len() > policy_dto::MAX_POLICY_BYTES {
        return Err(ApiError::bad_request("canonical policy exceeds 64 KiB"));
    }
    let checksum = digest(&bytes);
    policy_db::insert_policy(
        &mut tx,
        household_id,
        revision,
        POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "publish",
        None,
        now,
        actor,
    )
    .await?;
    policy_db::prune_history_on_conn(&mut tx, household_id, policy_dto::MAX_POLICY_HISTORY).await?;
    super::policy_approvals_service::validate_survivor_time_on_conn(&mut tx, &policy, now).await?;
    tx.commit().await?;
    Ok(PublishResponse {
        revision: revision as u64,
        body_sha256: checksum,
        status: "saved",
    })
}

/// Restore prior content as a NEW monotonic revision. Nothing is reset; the
/// source revision remains recorded as provenance, while its payload follows
/// the normal bounded-history retention policy.
pub async fn rollback(
    pool: &PgPool,
    actor: Uuid,
    household_id: Uuid,
    body: RollbackBody,
    now: DateTime<Utc>,
) -> ApiResult<PublishResponse> {
    if !valid_revision(body.source_revision) {
        return Err(ApiError::bad_request(
            "source_revision is outside its bound",
        ));
    }
    if let Some(expected) = body.expected_revision {
        if !valid_revision(expected) {
            return Err(ApiError::bad_request(
                "expected_revision is outside its bound",
            ));
        }
    }
    let source = body.source_revision as i64;

    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, household_id).await?;
    // Existence only; keep the exact publisher alive before origin/downstream locks.
    crate::auth::users::db::users::live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    require_admin_on_conn(&mut tx, household_id, actor).await?;
    if !policy_db::policy_exists_on_conn(&mut tx, household_id, source).await? {
        return Err(ApiError::not_found(
            "policy revision not found in this household",
        ));
    }
    let current = policy_db::current_revision_on_conn(&mut tx, household_id).await?;

    let Some((stored, schema_version, published_at, checksum)) =
        policy_db::policy_body_on_conn(&mut tx, household_id, source).await?
    else {
        return Err(ApiError::not_found(
            "policy revision not found in this household",
        ));
    };
    let mut policy = decode_stored_policy(
        &stored,
        schema_version,
        published_at,
        &checksum,
        household_id,
        source,
    )?;

    let head = current_policy_shape_on_conn(&mut tx, household_id, current)
        .await?
        .ok_or_else(|| ApiError::conflict("policy head is unavailable"))?;
    enforce_historical_exception_transition(&head, &policy, body.expected_revision)?;
    let current_managed = head.device_profile_assignments.is_some();
    let incoming_managed = policy.device_profile_assignments.is_some();
    // Managed head -> source without managed assignments would silently restore
    // local profile selection; that needs a separate explicit disable contract.
    enforce_assignment_transition(
        current,
        current_managed,
        incoming_managed,
        body.expected_revision,
    )?;

    let revision = current
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("policy revision counter exhausted"))?;
    policy.revision = revision as u64;
    policy.published_at = now;
    // Preserve the selected source exactly. Once authorized publication is
    // enabled, ledger/inventory revalidation must reject stale approvals;
    // silently stripping person or exception layers is not a rollback.
    validate_device_profile_assignments(&policy)?;
    let plan = prepare_origin_plan(&mut tx, household_id, &[&head, &policy], false).await?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    let locks = plan.lock(&mut tx, now).await?;
    super::policy_approvals_service::validate_references_on_conn(&mut tx, &policy, &locks, now)
        .await?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    policy.published_at = now;
    let bytes = canonical_bytes(&policy)?;
    if bytes.len() > policy_dto::MAX_POLICY_BYTES {
        return Err(ApiError::bad_request("canonical policy exceeds 64 KiB"));
    }
    let checksum = digest(&bytes);
    policy_db::insert_policy(
        &mut tx,
        household_id,
        revision,
        POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "rollback",
        Some(source),
        now,
        actor,
    )
    .await?;
    policy_db::prune_history_on_conn(&mut tx, household_id, policy_dto::MAX_POLICY_HISTORY).await?;
    super::policy_approvals_service::validate_survivor_time_on_conn(&mut tx, &policy, now).await?;
    tx.commit().await?;
    Ok(PublishResponse {
        revision: revision as u64,
        body_sha256: checksum,
        status: "saved",
    })
}

/// Names of changed content fields, excluding server-owned revision/time.
/// Values are never echoed in the response or audit trail.
fn changed_policy_fields(before: &Policy, after: &Policy) -> Vec<&'static str> {
    let mut changed = Vec::new();
    macro_rules! compare {
        ($field:ident) => {
            if before.$field != after.$field {
                changed.push(stringify!($field));
            }
        };
    }
    compare!(baseline);
    compare!(device_profiles);
    compare!(person_rules);
    compare!(exceptions);
    compare!(default_effect);
    compare!(timezone);
    compare!(stale_after_secs);
    compare!(event_retention_secs);
    compare!(device_profile_assignments);
    changed
}

/// An affirmative management action, never inferred from omission or JSON null.
/// Current-source disable changes only the assignment map; a historical source
/// must already be legacy None and is an explicit full rollback of that content.
/// Desired pins are deliberately unchanged, so saved does not mean delivered.
pub async fn disable_device_profiles(
    pool: &PgPool,
    actor: Uuid,
    household_id: Uuid,
    body: policy_dto::DisableDeviceProfilesBody,
    now: DateTime<Utc>,
) -> ApiResult<policy_dto::DisableDeviceProfilesResponse> {
    if !valid_revision(body.expected_revision) || !valid_revision(body.source_revision) {
        return Err(ApiError::bad_request(
            "policy revision is outside its bound",
        ));
    }
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, household_id).await?;
    // Existence only; keep the exact publisher alive before origin/downstream locks.
    crate::auth::users::db::users::live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    require_admin_on_conn(&mut tx, household_id, actor).await?;
    let current = policy_db::current_revision_on_conn(&mut tx, household_id).await?;
    if current != body.expected_revision as i64 {
        return Err(ApiError::conflict("policy revision changed"));
    }
    let Some((bytes, schema, published_at, checksum)) =
        policy_db::policy_body_on_conn(&mut tx, household_id, current).await?
    else {
        return Err(ApiError::conflict("managed policy head is unavailable"));
    };
    let head = decode_stored_policy(
        &bytes,
        schema,
        published_at,
        &checksum,
        household_id,
        current,
    )?;
    if head.device_profile_assignments.is_none() {
        return Err(ApiError::conflict(
            "managed device profile selection is already disabled",
        ));
    }
    let source = body.source_revision as i64;
    let (mut candidate, operation) = if source == current {
        (head.clone(), "disable_current")
    } else {
        let Some((bytes, schema, published_at, checksum)) =
            policy_db::policy_body_on_conn(&mut tx, household_id, source).await?
        else {
            return Err(ApiError::not_found(
                "policy revision not found in this household",
            ));
        };
        let policy = decode_stored_policy(
            &bytes,
            schema,
            published_at,
            &checksum,
            household_id,
            source,
        )?;
        if policy.device_profile_assignments.is_some() {
            return Err(ApiError::conflict(
                "historical disable source must use legacy profile selection",
            ));
        }
        (policy, "rollback_legacy")
    };
    enforce_historical_exception_transition(&head, &candidate, Some(body.expected_revision))?;
    candidate.device_profile_assignments = None;
    let changed_fields = changed_policy_fields(&head, &candidate);
    let revision = current
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("policy revision counter exhausted"))?;
    candidate.revision = revision as u64;
    candidate.published_at = now;
    // The typed source has passed full validation. Preserve all chosen content;
    // never clear person rules, change exception dates or silently strip grants.
    validate_device_profile_assignments(&candidate)?;
    let plan = prepare_origin_plan(&mut tx, household_id, &[&head, &candidate], true).await?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    let locks = plan.lock(&mut tx, now).await?;
    super::policy_approvals_service::validate_references_on_conn(&mut tx, &candidate, &locks, now)
        .await?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    candidate.published_at = now;
    let bytes = canonical_bytes(&candidate)?;
    if bytes.len() > policy_dto::MAX_POLICY_BYTES {
        return Err(ApiError::bad_request("canonical policy exceeds 64 KiB"));
    }
    let checksum = digest(&bytes);
    // Classify as the existing derived rollback kind and retain source lineage;
    // the HTTP audit operation distinguishes affirmative selection disable.
    policy_db::insert_policy(
        &mut tx,
        household_id,
        revision,
        POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "rollback",
        Some(source),
        now,
        actor,
    )
    .await?;
    let mut gateways_still_pinned_to_managed = BTreeSet::new();
    let mut pins = sqlx::query_as::<_, (Uuid, i64, Vec<u8>, i32, DateTime<Utc>, String)>(
        "SELECT d.gateway_id, p.revision, p.body, p.schema_version, p.published_at, p.body_sha256 \
         FROM (SELECT household_id,gateway_id,revision FROM network_gateway_desired_policy \
               UNION SELECT household_id,gateway_id,policy_revision AS revision \
               FROM network_proxy_runtime_desired WHERE policy_revision IS NOT NULL) d \
         JOIN network_policies p \
         ON p.household_id = d.household_id AND p.revision = d.revision \
         WHERE d.household_id = $1 ORDER BY d.gateway_id,p.revision",
    )
    .bind(household_id)
    .fetch(&mut *tx);
    while let Some((gateway, pinned_revision, bytes, schema, published_at, checksum)) =
        pins.try_next().await?
    {
        let pinned = decode_stored_policy(
            &bytes,
            schema,
            published_at,
            &checksum,
            household_id,
            pinned_revision,
        )?;
        if pinned.device_profile_assignments.is_some() {
            gateways_still_pinned_to_managed.insert(gateway);
        }
    }
    drop(pins);
    policy_db::prune_history_on_conn(&mut tx, household_id, policy_dto::MAX_POLICY_HISTORY).await?;
    super::policy_approvals_service::validate_survivor_time_on_conn(&mut tx, &candidate, now)
        .await?;
    tx.commit().await?;
    Ok(policy_dto::DisableDeviceProfilesResponse {
        revision: revision as u64,
        body_sha256: checksum,
        status: "saved",
        source_revision: body.source_revision,
        operation,
        changed_fields,
        gateways_still_pinned_to_managed: gateways_still_pinned_to_managed.into_iter().collect(),
    })
}

/// Save (propose) a desired revision for an active gateway in the same
/// household and of the gateway's own stored kind. No applied/enforced state
/// is written and no acknowledgement endpoint is exposed in this slice.
pub async fn set_desired(
    pool: &PgPool,
    actor: Uuid,
    household_id: Uuid,
    gateway_id: Uuid,
    body: DesiredPolicyBody,
) -> ApiResult<DesiredPolicy> {
    if !valid_revision(body.revision) {
        return Err(ApiError::bad_request("revision is outside its bound"));
    }
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, household_id).await?;
    require_admin_on_conn(&mut tx, household_id, actor).await?;
    let kind = gateway_db::active_gateway_kind_on_conn(&mut tx, household_id, gateway_id)
        .await?
        .ok_or_else(scoped_not_found)?;
    let policy = load_stored_policy_on_conn(&mut tx, household_id, body.revision as i64).await?;
    let current = policy_db::current_revision_on_conn(&mut tx, household_id).await?;
    let head = current_policy_shape_on_conn(&mut tx, household_id, current).await?;
    if head
        .as_ref()
        .is_some_and(|policy| policy.device_profile_assignments.is_some())
        && policy.device_profile_assignments.is_none()
    {
        return Err(ApiError::conflict(
            "managed device-profile assignments cannot be disabled by selecting a legacy revision",
        ));
    }
    let old_desired = policy_db::get_desired_on_conn(&mut tx, household_id, gateway_id).await?;
    let old_policy = if let Some(old) = old_desired {
        Some(load_stored_policy_on_conn(&mut tx, household_id, old.revision).await?)
    } else {
        None
    };
    let mut participants = vec![&policy];
    if let Some(head) = &head {
        participants.push(head);
    }
    if let Some(old) = &old_policy {
        participants.push(old);
    }
    let plan = prepare_origin_plan(&mut tx, household_id, &participants, false).await?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, Utc::now()).await?;
    let locks = plan.lock(&mut tx, now).await?;
    if !gateway_db::lock_gateway_on_conn(&mut tx, household_id, gateway_id).await?
        || gateway_db::active_gateway_kind_on_conn(&mut tx, household_id, gateway_id)
            .await?
            .as_deref()
            != Some(kind.as_str())
    {
        return Err(scoped_not_found());
    }
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    super::policy_approvals_service::validate_references_on_conn(&mut tx, &policy, &locks, now)
        .await?;
    policy_db::upsert_desired(
        &mut tx,
        household_id,
        gateway_id,
        &kind,
        body.revision as i64,
        actor,
    )
    .await?;
    let desired = policy_db::get_desired_on_conn(&mut tx, household_id, gateway_id)
        .await?
        .ok_or_else(scoped_not_found)?;
    super::policy_approvals_service::validate_survivor_time_on_conn(&mut tx, &policy, now).await?;
    tx.commit().await?;
    Ok(desired)
}

/// Scoped worker retrieval. The bearer credential must be active, unrevoked,
/// in the exact household/gateway/kind it claims, carry the explicit
/// `read_policy` command and hold no cookie or dashboard session.
pub async fn read_policy(
    pool: &PgPool,
    bearer: Option<&str>,
    body: super::policy_dto::ReadPolicyBody,
    now: DateTime<Utc>,
) -> ApiResult<PolicyReadResponse> {
    let (credential_id, secret) =
        gateway_auth::parse_bearer(bearer).ok_or_else(worker_auth_error)?;
    if body.audience != gateway_auth::AUDIENCE || body.command != gateway_auth::COMMAND_READ_POLICY
    {
        return Err(worker_auth_error());
    }
    let kind = super::gateway_dto::normalize_kind(&body.kind).map_err(|_| worker_auth_error())?;
    let mut tx = pool.begin().await?;
    match db::lock_household(&mut tx, body.household_id).await {
        Ok(_) => {}
        Err(sqlx::Error::RowNotFound) => return Err(worker_auth_error()),
        Err(error) => return Err(error.into()),
    }
    // Authenticate before touching dashboard origins. This nonlocking peek is
    // only preflight; it cannot authorize the final response or mark usage.
    let peek = gateway_db::peek_auth_credential_scoped(
        &mut tx,
        credential_id,
        body.household_id,
        body.gateway_id,
        &kind,
    )
    .await?
    .ok_or_else(worker_auth_error)?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    check_worker_credential(&peek, secret, now)?;
    let desired = policy_db::get_desired_on_conn(&mut tx, body.household_id, body.gateway_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("no policy assigned to this gateway in this household")
        })?;
    if desired.kind != kind {
        return Err(worker_auth_error());
    }
    let (stored, schema_version, db_published_at, body_sha256) =
        policy_db::policy_body_on_conn(&mut tx, body.household_id, desired.revision)
            .await?
            .ok_or_else(|| {
                ApiError::not_found("no policy assigned to this gateway in this household")
            })?;
    let policy = decode_stored_policy(
        &stored,
        schema_version,
        db_published_at,
        &body_sha256,
        body.household_id,
        desired.revision,
    )?;
    let current = policy_db::current_revision_on_conn(&mut tx, body.household_id).await?;
    let head = current_policy_shape_on_conn(&mut tx, body.household_id, current).await?;
    let mut participants = vec![&policy];
    if let Some(head) = &head {
        participants.push(head);
    }
    let plan = prepare_origin_plan(&mut tx, body.household_id, &participants, false).await?;
    let locks = plan.lock(&mut tx, now).await?;
    if !gateway_db::lock_gateway_on_conn(&mut tx, body.household_id, body.gateway_id).await? {
        return Err(worker_auth_error());
    }
    let credential = gateway_db::auth_credential_scoped(
        &mut tx,
        credential_id,
        body.household_id,
        body.gateway_id,
        &kind,
    )
    .await?
    .ok_or_else(worker_auth_error)?;
    let now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    check_worker_credential(&credential, secret, now)?;
    let actual_desired =
        policy_db::get_desired_on_conn(&mut tx, body.household_id, body.gateway_id)
            .await?
            .ok_or_else(worker_auth_error)?;
    if actual_desired.kind != kind || actual_desired.revision != desired.revision {
        return Err(ApiError::conflict(
            "desired policy changed during verification",
        ));
    }
    super::policy_approvals_service::validate_references_on_conn(&mut tx, &policy, &locks, now)
        .await?;
    // Reference checks can themselves wait; credential expiry needs a final
    // database clock as well, rather than trusting the earlier auth timestamp.
    let final_now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    check_worker_credential(&credential, secret, final_now)?;
    if policy
        .exceptions
        .iter()
        .any(|exception| !exception.valid_at(final_now))
    {
        return Err(ApiError::conflict(
            "policy approval expired during verification",
        ));
    }
    // Usage is the last mutation, but its UPDATE may itself wait. Validate
    // both independent authority windows against ONE post-mutation DB clock;
    // any invalidity rolls the usage write back with the transaction.
    gateway_db::mark_credential_used(&mut tx, credential.id).await?;
    let final_now = super::policy_approvals_service::fresh_clock(&mut tx, now).await?;
    check_worker_credential(&credential, secret, final_now)?;
    if policy
        .exceptions
        .iter()
        .any(|exception| !exception.valid_at(final_now))
    {
        return Err(ApiError::conflict(
            "policy approval expired during verification",
        ));
    }
    tx.commit().await?;
    Ok(PolicyReadResponse {
        gateway_id: credential.gateway_id,
        revision: policy.revision,
        original_published_at: policy.published_at,
        schema_version,
        policy,
        body_sha256,
    })
}

#[cfg(test)]
mod managed_storage_tests {
    use super::*;

    #[test]
    fn stored_policy_integrity_prevents_downgrade_by_partial_decode_or_corruption() {
        let household = Uuid::new_v4();
        let now = Utc::now();
        let draft: PolicyDraft = serde_json::from_value(serde_json::json!({
            "baseline":[],"device_profiles":{"limited":[]},
            "default_effect":"deny","timezone":"UTC",
            "stale_after_secs":3600,"event_retention_secs":86400,
            "device_profile_assignments":{"by_device":{},"fallback_profile":"limited"}
        }))
        .unwrap();
        let policy = build_policy(draft, household, 1, now).unwrap();
        let bytes = canonical_bytes(&policy).unwrap();
        let checksum = digest(&bytes);
        let db_time = DateTime::<Utc>::from_timestamp_micros(now.timestamp_micros()).unwrap();
        let round_trip = decode_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            db_time,
            &checksum,
            household,
            1,
        )
        .unwrap();
        assert_eq!(
            round_trip.published_at, now,
            "database precision must not freshen or rewrite policy age"
        );
        assert!(
            decode_stored_policy(&bytes, POLICY_SCHEMA_VERSION, now, &checksum, household, 1)
                .is_ok()
        );
        assert!(decode_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            now,
            "incorrect",
            household,
            1
        )
        .is_err());
        assert!(
            decode_stored_policy(&bytes, POLICY_SCHEMA_VERSION, now, &checksum, household, 2)
                .is_err()
        );
        assert!(decode_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            now,
            &checksum,
            Uuid::new_v4(),
            1
        )
        .is_err());
        let mut truncated = serde_json::to_value(&policy).unwrap();
        truncated
            .as_object_mut()
            .unwrap()
            .remove("device_profile_assignments");
        let truncated = serde_json::to_vec(&truncated).unwrap();
        assert!(decode_stored_policy(
            &truncated,
            POLICY_SCHEMA_VERSION,
            now,
            &checksum,
            household,
            1
        )
        .is_err());
        let mut unknown = serde_json::to_value(&policy).unwrap();
        unknown["unrecognized_contract"] = serde_json::json!({"allow":true});
        let unknown = serde_json::to_vec(&unknown).unwrap();
        assert!(decode_stored_policy(
            &unknown,
            POLICY_SCHEMA_VERSION,
            now,
            &digest(&unknown),
            household,
            1
        )
        .is_err());
    }
}
