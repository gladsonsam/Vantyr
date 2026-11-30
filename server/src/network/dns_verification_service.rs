//! Controlled-query verification service.
//!
//! Issue and complete reuse the exact maintained approval authority on the
//! caller's current cookie origin. Worker delivery generates the only proof
//! copy, stores just its digest in the same transaction, and never persists or
//! logs the secret. A completion witnesses one controlled TXT exchange: it is
//! not device installation, traffic coverage or a filtering-enforcement badge.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::auth::users::db::sessions::live_oidc_origin_on_conn;
use crate::auth::users::db::users::live_policy_publisher_on_conn;
use crate::error::{ApiError, ApiResult};

use super::{
    db, dns_endpoint_db as endpoint_db, dns_endpoint_dto as endpoint_dto,
    dns_endpoint_service as endpoints, dns_verification_db as verification_db,
    dns_verification_dto as dto, gateway_auth, gateway_db, gateway_service,
    policy_approval_authority,
};

fn worker_auth_error() -> ApiError {
    ApiError::status(StatusCode::UNAUTHORIZED, "invalid gateway credential")
}

fn transport_from_row(raw: &str) -> ApiResult<endpoint_dto::Transport> {
    endpoint_dto::Transport::parse(raw).ok_or_else(|| {
        ApiError::Internal(anyhow::anyhow!("stored verification transport is invalid"))
    })
}

/// Metadata outcome plus the worker response. Scope ids come only from the
/// authenticated credential, never from the worker's claimed body.
pub struct ChallengeReadOutcome {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub response: dto::ChallengeReadResponse,
}

/// Authenticated worker pull of undelivered challenges. Every pending origin
/// in the household is SHARE-locked, sorted by session id, before the gateway,
/// credential and challenge row locks are taken. Proofs are generated here and
/// only their digests reach storage.
pub async fn read_challenges(
    pool: &PgPool,
    bearer: Option<&str>,
    body: dto::ChallengeReadBody,
    now: DateTime<Utc>,
) -> ApiResult<ChallengeReadOutcome> {
    dto::validate_read_body(&body)?;
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, body.household_id).await?;
    let pre_now = endpoints::fresh_clock(&mut tx, now).await?;
    // Bounded authentication-only peek before acquiring any originating root.
    // This cannot authorize the final return; actual secret/scope is rechecked
    // under the maintained gateway/credential locks below.
    let (credential_id, secret) =
        gateway_auth::parse_bearer(bearer).ok_or_else(worker_auth_error)?;
    let peek = gateway_db::peek_auth_credential_scoped(
        &mut tx,
        credential_id,
        body.household_id,
        body.gateway_id,
        "dns",
    )
    .await?
    .ok_or_else(worker_auth_error)?;
    if !gateway_auth::verify_secret(secret, &peek.secret_hash)
        || peek.revoked_at.is_some()
        || peek.gateway_revoked_at.is_some()
        || !peek.gateway_enabled
        || peek.expires_at <= pre_now
        || peek.audience != gateway_auth::AUDIENCE
        || !peek
            .allowed_commands
            .iter()
            .any(|c| c == gateway_auth::COMMAND_READ_DNS_MANAGEMENT)
    {
        return Err(worker_auth_error());
    }

    let pending = verification_db::pending_challenges_on_conn(
        &mut tx,
        body.household_id,
        body.gateway_id,
        body.boot_id,
        body.report_id,
        pre_now,
        dto::MAX_CHALLENGES as i64,
    )
    .await?;
    let mut roots = std::collections::BTreeMap::new();
    for row in &pending {
        if row.credential_id != credential_id {
            continue;
        }
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT user_id FROM dashboard_sessions WHERE id = $1")
                .bind(row.dashboard_session_id)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(owner) = owner {
            roots.insert(row.dashboard_session_id, owner);
        }
    }
    let mut live_roots = std::collections::BTreeMap::new();
    for (id, owner) in roots {
        if live_oidc_origin_on_conn(&mut tx, id, owner, pre_now)
            .await?
            .is_some()
        {
            live_roots.insert(id, owner);
        }
    }
    // All candidate roots are held before the maintained proof touches any
    // downstream network session. A dead origin invalidates only its own work.
    let mut valid = Vec::new();
    for row in pending {
        let Some(owner) = live_roots.get(&row.dashboard_session_id) else {
            continue;
        };
        if row.credential_id != credential_id {
            continue;
        }
        match policy_approval_authority::verify_on_conn(
            &mut tx,
            body.household_id,
            *owner,
            Some(row.dashboard_session_id),
            row.origin_session_id,
            pre_now,
        )
        .await
        {
            Ok(authority) => valid.push((row, authority.origin_expires_at)),
            Err(ApiError::Forbidden(_)) => continue,
            Err(error) => return Err(error),
        }
    }
    if !gateway_db::lock_gateway_on_conn(&mut tx, body.household_id, body.gateway_id).await? {
        return Err(worker_auth_error());
    }
    let locked_now = endpoints::fresh_clock(&mut tx, now).await?;
    let worker = gateway_service::authorize_worker_on_conn(
        &mut tx,
        bearer,
        body.household_id,
        body.gateway_id,
        "dns",
        gateway_auth::COMMAND_READ_DNS_MANAGEMENT,
        locked_now,
    )
    .await?;
    let credential_expiry = endpoint_db::credential_expiry_on_conn(
        &mut tx,
        worker.household_id,
        worker.gateway_id,
        worker.id,
    )
    .await?
    .ok_or_else(worker_auth_error)?;
    let report =
        endpoint_db::latest_report_on_conn(&mut tx, worker.household_id, worker.gateway_id)
            .await?
            .ok_or_else(|| ApiError::conflict("no endpoint report is live for this gateway"))?;
    if report.report_id != body.report_id
        || report.boot_id != body.boot_id
        || report.credential_id != worker.id
        || report.expires_at <= locked_now
    {
        return Err(ApiError::conflict(
            "report identity, credential or expiry does not match",
        ));
    }
    endpoints::validate_report_policy_on_conn(
        &mut tx,
        worker.household_id,
        worker.gateway_id,
        report.policy_revision as u64,
        report.policy_published_at,
        &report.policy_sha256,
    )
    .await?;
    verification_db::sweep_expired_on_conn(
        &mut tx,
        worker.household_id,
        worker.gateway_id,
        locked_now,
    )
    .await?;
    let mut challenges = Vec::with_capacity(valid.len());
    let mut live_until = credential_expiry.min(report.expires_at);
    for (row, origin_expiry) in valid {
        let delivered_at = endpoints::fresh_clock(&mut tx, now).await?;
        if row.report_id != report.report_id
            || row.boot_id != report.boot_id
            || row.policy_revision != report.policy_revision
            || row.policy_published_at.timestamp_micros()
                != report.policy_published_at.timestamp_micros()
            || row.policy_sha256 != report.policy_sha256
            || row.expires_at <= delivered_at
            || origin_expiry <= delivered_at
        {
            continue;
        }
        let proof = dto::generate_proof();
        if !verification_db::deliver_proof_on_conn(
            &mut tx,
            worker.household_id,
            worker.gateway_id,
            row.challenge_id,
            &dto::hash_proof(&proof),
            delivered_at,
            delivered_at,
        )
        .await?
        {
            continue;
        }
        live_until = live_until.min(row.expires_at).min(origin_expiry);
        challenges.push(dto::WorkerChallenge {
            challenge_id: row.challenge_id,
            boot_id: row.boot_id,
            report_id: row.report_id,
            transport: transport_from_row(&row.transport)?,
            policy_revision: row.policy_revision as u64,
            policy_published_at: row.policy_published_at,
            policy_sha256: row.policy_sha256,
            qname: row.qname,
            proof,
            expires_at: row.expires_at,
        });
    }
    // Usage is last mutation; the post-write clock fences every returned window.
    gateway_db::mark_credential_used(&mut tx, worker.id).await?;
    let final_now = endpoints::fresh_clock(&mut tx, now).await?;
    if live_until <= final_now {
        return Err(ApiError::conflict(
            "verification authority expired during delivery",
        ));
    }
    tx.commit().await?;
    Ok(ChallengeReadOutcome {
        household_id: worker.household_id,
        gateway_id: worker.gateway_id,
        response: dto::ChallengeReadResponse {
            server_time: final_now,
            challenges,
        },
    })
}

/// Admin issue: h -> exact origin SHARE (maintained authority) -> g -> c ->
/// challenge. The caller's cookie session id is required and never taken from
/// a stored label or from the request body.
pub async fn issue_challenge(
    pool: &PgPool,
    actor: Uuid,
    dashboard_session_id: Option<i64>,
    hid: Uuid,
    gid: Uuid,
    body: dto::IssueChallengeBody,
    now: DateTime<Utc>,
) -> ApiResult<dto::IssueChallengeResponse> {
    dto::validate_issue_body(&body)?;

    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    let approver = policy_approval_authority::verify_on_conn(
        &mut tx,
        hid,
        actor,
        dashboard_session_id,
        body.origin_session_id,
        now,
    )
    .await?;

    if !gateway_db::lock_gateway_on_conn(&mut tx, hid, gid).await? {
        return Err(ApiError::not_found(
            "active gateway not found in this household",
        ));
    }
    let report = endpoint_db::latest_report_on_conn(&mut tx, hid, gid)
        .await?
        .ok_or_else(|| ApiError::conflict("no endpoint report is live for this gateway"))?;
    if report.report_id != body.report_id || report.expires_at <= now {
        return Err(ApiError::conflict("report id or expiry does not match"));
    }
    endpoints::validate_report_policy_on_conn(
        &mut tx,
        hid,
        gid,
        report.policy_revision as u64,
        report.policy_published_at,
        &report.policy_sha256,
    )
    .await?;
    let credential_expiry =
        endpoint_db::credential_expiry_on_conn(&mut tx, hid, gid, report.credential_id)
            .await?
            .filter(|expiry| *expiry > now)
            .ok_or_else(|| ApiError::conflict("reporting credential is no longer live"))?;

    verification_db::sweep_expired_on_conn(&mut tx, hid, gid, now).await?;
    if verification_db::count_live_on_conn(&mut tx, hid, gid, now).await?
        >= dto::MAX_CHALLENGES as i64
    {
        return Err(ApiError::conflict("challenge capacity reached"));
    }

    let actual: Vec<endpoint_dto::ActualEndpoint> =
        serde_json::from_value(report.endpoints.clone())
            .map_err(|e| ApiError::Internal(e.into()))?;
    if !actual
        .iter()
        .any(|endpoint| endpoint.transport == body.transport)
    {
        return Err(ApiError::conflict(
            "selected transport was not reported by this worker",
        ));
    }
    let qname = dto::generate_qname();
    let created_at = endpoints::fresh_clock(&mut tx, now).await?;
    let expires_at = (created_at + chrono::Duration::seconds(dto::CHALLENGE_TTL_SECS))
        .min(report.expires_at)
        .min(credential_expiry)
        .min(approver.origin_expires_at);
    if expires_at <= created_at {
        return Err(ApiError::conflict("challenge window is exhausted"));
    }

    let row = verification_db::ChallengeRow {
        household_id: hid,
        gateway_id: gid,
        challenge_id: Uuid::new_v4(),
        report_id: report.report_id,
        boot_id: report.boot_id,
        credential_id: report.credential_id,
        dashboard_session_id: approver.dashboard_session_id,
        origin_session_id: approver.origin_session_id,
        transport: body.transport.as_str().to_owned(),
        policy_revision: report.policy_revision,
        policy_published_at: report.policy_published_at,
        policy_sha256: report.policy_sha256.clone(),
        qname: qname.clone(),
        proof_hash: None,
        delivered_at: None,
        created_at,
        expires_at,
    };
    verification_db::insert_challenge_on_conn(&mut tx, &row).await?;

    let final_now = endpoints::fresh_clock(&mut tx, now).await?;
    if final_now >= expires_at
        || approver.origin_expires_at <= final_now
        || credential_expiry <= final_now
    {
        return Err(ApiError::conflict("authority expired during issue"));
    }
    tx.commit().await?;
    Ok(dto::IssueChallengeResponse {
        challenge_id: row.challenge_id,
        qname,
        transport: body.transport,
        expires_at,
        scope: dto::SCOPE,
    })
}

/// Admin completion: the submitted proof is checked in constant time against
/// the stored hash, the exact current origin/binding/admin is re-proved, the
/// challenge is deleted, and a bounded latest marker is written.
pub async fn complete_challenge(
    pool: &PgPool,
    actor: Uuid,
    dashboard_session_id: Option<i64>,
    hid: Uuid,
    gid: Uuid,
    challenge_id: Uuid,
    body: dto::CompleteChallengeBody,
    now: DateTime<Utc>,
) -> ApiResult<dto::CompleteChallengeResponse> {
    dto::validate_complete_body(&body)?;

    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    // Coordinate peek under the household lock only: take the exact origin
    // SHARE through the maintained authority BEFORE locking the challenge row.
    let pending = verification_db::peek_challenge_on_conn(&mut tx, hid, gid, challenge_id)
        .await?
        .ok_or_else(|| ApiError::not_found("challenge not found"))?;
    let approver = policy_approval_authority::verify_on_conn(
        &mut tx,
        hid,
        actor,
        dashboard_session_id,
        pending.origin_session_id,
        now,
    )
    .await?;
    if approver.dashboard_session_id != pending.dashboard_session_id {
        return Err(ApiError::forbidden());
    }
    if !gateway_db::lock_gateway_on_conn(&mut tx, hid, gid).await? {
        return Err(ApiError::not_found(
            "active gateway not found in this household",
        ));
    }
    let report = endpoint_db::latest_report_on_conn(&mut tx, hid, gid)
        .await?
        .ok_or_else(|| ApiError::conflict("endpoint report is unavailable"))?;
    let credential_expiry =
        endpoint_db::credential_expiry_on_conn(&mut tx, hid, gid, pending.credential_id)
            .await?
            .ok_or_else(|| ApiError::conflict("reporting credential is no longer live"))?;
    endpoints::validate_report_policy_on_conn(
        &mut tx,
        hid,
        gid,
        report.policy_revision as u64,
        report.policy_published_at,
        &report.policy_sha256,
    )
    .await?;
    if report.report_id != pending.report_id
        || report.boot_id != pending.boot_id
        || report.credential_id != pending.credential_id
        || report.policy_revision != pending.policy_revision
        || report.policy_published_at.timestamp_micros()
            != pending.policy_published_at.timestamp_micros()
        || report.policy_sha256 != pending.policy_sha256
    {
        return Err(ApiError::conflict(
            "challenge no longer matches the live report",
        ));
    }
    let challenge = verification_db::challenge_on_conn(&mut tx, hid, gid, challenge_id)
        .await?
        .ok_or_else(|| ApiError::not_found("challenge not found"))?;
    if challenge.origin_session_id != approver.origin_session_id
        || challenge.dashboard_session_id != pending.dashboard_session_id
    {
        return Err(ApiError::conflict(
            "challenge origin changed during completion",
        ));
    }
    if approver.dashboard_session_id != challenge.dashboard_session_id {
        return Err(ApiError::forbidden());
    }

    let final_now = endpoints::fresh_clock(&mut tx, now).await?;
    if challenge.expires_at <= final_now
        || approver.origin_expires_at <= final_now
        || report.expires_at <= final_now
        || credential_expiry <= final_now
    {
        return Err(ApiError::conflict("challenge or authority expired"));
    }
    let stored_hash = challenge
        .proof_hash
        .as_deref()
        .ok_or_else(|| ApiError::conflict("challenge proof was not delivered"))?;
    if !dto::proof_matches(&body.proof, stored_hash) {
        return Err(ApiError::bad_request("proof does not match this challenge"));
    }
    let transport = transport_from_row(&challenge.transport)?;
    let expires_at = (final_now + chrono::Duration::seconds(dto::VERIFICATION_TTL_SECS))
        .min(approver.origin_expires_at)
        .min(report.expires_at)
        .min(credential_expiry);
    if expires_at <= final_now {
        return Err(ApiError::conflict("verification window is exhausted"));
    }

    verification_db::delete_challenge_on_conn(&mut tx, hid, gid, challenge_id).await?;
    verification_db::upsert_verification_on_conn(
        &mut tx,
        hid,
        gid,
        Uuid::new_v4(),
        challenge.challenge_id,
        challenge.report_id,
        challenge.credential_id,
        challenge.dashboard_session_id,
        challenge.origin_session_id,
        &challenge.transport,
        challenge.policy_revision,
        challenge.policy_published_at,
        &challenge.policy_sha256,
        final_now,
        expires_at,
    )
    .await?;

    // A write may have waited; recheck origin liveness once more before commit.
    let commit_now = endpoints::fresh_clock(&mut tx, now).await?;
    if approver.origin_expires_at <= commit_now
        || expires_at <= commit_now
        || report.expires_at <= commit_now
        || credential_expiry <= commit_now
    {
        return Err(ApiError::conflict("authority expired during completion"));
    }
    tx.commit().await?;
    Ok(dto::CompleteChallengeResponse {
        challenge_id: challenge.challenge_id,
        report_id: challenge.report_id,
        transport,
        completed_at: final_now,
        expires_at,
        scope: dto::SCOPE,
    })
}

/// Rebuild a live status witness from current authority; persisted completion
/// metadata alone is never a current badge. Caller holds household, but has
/// not locked gateway/credentials yet, so this exact root is acquired first.
pub(super) async fn live_status_on_conn(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    report: Option<&endpoint_db::EndpointReportRow>,
    row: verification_db::VerificationRow,
    now: DateTime<Utc>,
) -> ApiResult<Option<dto::VerificationStatusView>> {
    let Some(report) = report else {
        return Ok(None);
    };
    if row.report_id != report.report_id
        || row.credential_id != report.credential_id
        || row.policy_revision != report.policy_revision
        || row.policy_published_at.timestamp_micros()
            != report.policy_published_at.timestamp_micros()
        || row.policy_sha256 != report.policy_sha256
    {
        return Ok(None);
    }
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT user_id FROM dashboard_sessions WHERE id = $1")
            .bind(row.dashboard_session_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(owner) = owner else {
        return Ok(None);
    };
    let authority = match policy_approval_authority::verify_on_conn(
        conn,
        hid,
        owner,
        Some(row.dashboard_session_id),
        row.origin_session_id,
        now,
    )
    .await
    {
        Ok(value) => value,
        Err(ApiError::Forbidden(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if !gateway_db::lock_gateway_on_conn(conn, hid, gid).await? {
        return Ok(None);
    }
    let Some(credential_expiry) =
        endpoint_db::credential_expiry_on_conn(conn, hid, gid, row.credential_id).await?
    else {
        return Ok(None);
    };
    match endpoints::validate_report_policy_on_conn(
        conn,
        hid,
        gid,
        row.policy_revision as u64,
        row.policy_published_at,
        &row.policy_sha256,
    )
    .await
    {
        Ok(()) => {}
        Err(ApiError::Conflict(_)) => return Ok(None),
        Err(error) => return Err(error),
    }
    let final_now = endpoints::fresh_clock(conn, now).await?;
    if row.expires_at <= final_now
        || report.expires_at <= final_now
        || credential_expiry <= final_now
        || authority.origin_expires_at <= final_now
    {
        return Ok(None);
    }
    Ok(Some(dto::VerificationStatusView::from_row(row)?))
}
