//! Bounded DNS endpoint report and advertised-intent operations.
//!
//! Worker reports are authenticated with the existing scoped gateway credential
//! helper. That helper validates the secret/scope but does not return expiry,
//! so the expiry is read in a scoped row read under the same h -> g -> c lock
//! and rechecked against a fresh database clock after every wait/mutation.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{authz, db, dns_endpoint_db as endpoint_db, dns_endpoint_dto as dto};
use super::{gateway_db, gateway_service, policy_db, policy_dto, policy_stored};
use crate::error::{ApiError, ApiResult};

fn worker_auth_error() -> ApiError {
    ApiError::status(
        axum::http::StatusCode::UNAUTHORIZED,
        "invalid gateway credential",
    )
}

/// Database clock after lock waits; caller request time is only a lower bound.
pub(super) async fn fresh_clock(
    conn: &mut PgConnection,
    lower_bound: DateTime<Utc>,
) -> ApiResult<DateTime<Utc>> {
    let database_now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *conn)
        .await?;
    let now = lower_bound.max(database_now);
    DateTime::from_timestamp_micros(now.timestamp_micros())
        .ok_or_else(|| ApiError::bad_request("endpoint time is out of range"))
}

async fn require_admin(conn: &mut PgConnection, hid: Uuid, actor: Uuid) -> ApiResult<()> {
    if authz::has_grant_on_conn(conn, actor, hid, authz::NetworkGrant::Admin).await? {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

/// Recompute the full assigned policy digest from the maintained canonical
/// bytes, and require the reported revision/publish time/digest to match both
/// the stored policy and the actually assigned desired pointer. No reduced
/// policy is ever reconstructed for this check.
pub(super) async fn validate_report_policy_on_conn(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    revision: u64,
    published_at: DateTime<Utc>,
    sha256: &str,
) -> ApiResult<()> {
    let revision_i64 = revision as i64;
    let desired = policy_db::get_desired_on_conn(conn, hid, gid)
        .await?
        .ok_or_else(|| ApiError::conflict("gateway has no explicit desired policy"))?;
    if desired.revision != revision_i64 {
        return Err(ApiError::conflict(
            "reported policy is not the assigned desired policy for this gateway",
        ));
    }
    let (bytes, schema, stored_published_at, checksum) =
        policy_db::policy_body_on_conn(conn, hid, revision_i64)
            .await?
            .ok_or_else(|| ApiError::conflict("reported policy revision is unavailable"))?;
    let policy = policy_stored::decode_stored_policy(
        &bytes,
        schema,
        stored_published_at,
        &checksum,
        hid,
        revision_i64,
    )?;
    if policy.published_at.timestamp_micros() != published_at.timestamp_micros() {
        return Err(ApiError::conflict(
            "reported policy publish time does not match",
        ));
    }
    let canonical = policy_dto::canonical_bytes(&policy)?;
    if policy_dto::digest(&canonical) != sha256 {
        return Err(ApiError::conflict("reported policy digest does not match"));
    }
    Ok(())
}

/// Metadata outcome plus the receipt. The scope ids come only from the
/// authenticated credential, never from the worker's claimed body.
pub struct EndpointReportOutcome {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub receipt: dto::EndpointReportReceipt,
}

/// Authenticated worker report of the actual listeners it bound. Receipt
/// freshness is capped at 120s and at the credential expiry; a changed report
/// identity OR an expired prior receipt mints a fresh id and deletes prior
/// challenges plus the latest verification, while a same-identity, still-live
/// renewal extends the receipt in place without discarding delivered challenges.
pub async fn report_endpoints(
    pool: &PgPool,
    bearer: Option<&str>,
    body: dto::EndpointReportBody,
    now: DateTime<Utc>,
) -> ApiResult<EndpointReportOutcome> {
    dto::validate_report_body(&body, now)?;
    let identity = dto::report_identity_sha256(&body)?;

    let mut tx = pool.begin().await?;
    if !gateway_db::lock_household_and_gateway(&mut tx, body.household_id, body.gateway_id).await? {
        return Err(worker_auth_error());
    }
    let worker = gateway_service::authorize_worker_on_conn(
        &mut tx,
        bearer,
        body.household_id,
        body.gateway_id,
        "dns",
        gateway_auth_command(),
        now,
    )
    .await?;
    let credential_expiry = endpoint_db::credential_expiry_on_conn(
        &mut tx,
        worker.household_id,
        worker.gateway_id,
        worker.id,
    )
    .await?
    .filter(|expiry| *expiry > now)
    .ok_or_else(worker_auth_error)?;

    validate_report_policy_on_conn(
        &mut tx,
        worker.household_id,
        worker.gateway_id,
        body.policy_revision,
        body.policy_published_at,
        &body.policy_sha256,
    )
    .await?;

    let latest =
        endpoint_db::latest_report_on_conn(&mut tx, worker.household_id, worker.gateway_id).await?;

    // All waits/mutations are behind us. One final database clock decides
    // whether any authority is still live; otherwise the transaction rolls back.
    let final_now = fresh_clock(&mut tx, now).await?;
    if body.observed_at < final_now - dto::MAX_OBSERVED_AGE
        || body.observed_at > final_now + dto::MAX_FUTURE_SKEW
    {
        return Err(ApiError::conflict(
            "observation became stale after lock waits",
        ));
    }
    if credential_expiry <= final_now {
        return Err(ApiError::conflict(
            "worker credential expired during report",
        ));
    }
    let expires_at =
        (final_now + chrono::Duration::seconds(dto::RECEIPT_TTL_SECS)).min(credential_expiry);
    if expires_at <= final_now {
        return Err(ApiError::conflict("endpoint receipt window is exhausted"));
    }

    // Reuse requires the SAME identity, boot and live credential AND a prior
    // receipt that is still unexpired at the final database clock. A renewal
    // of the same canonical report extends its receipt in place so unrelated,
    // already delivered challenges are not discarded merely because a renewal
    // arrived. Once the original receipt has expired, its report_id is no
    // longer reusable: a fresh id is minted and prior challenges plus the
    // latest verification are invalidated (an expired identity cannot revive
    // an old verification).
    let reuse = latest.as_ref().is_some_and(|row| {
        row.identity_sha256 == identity
            && row.credential_id == worker.id
            && row.boot_id == body.boot_id
            && row.expires_at > final_now
    });
    let report_id = if reuse {
        latest.as_ref().map(|row| row.report_id).unwrap()
    } else {
        // Fresh id on identity change, credential/boot change or an expired
        // original receipt: delete the old challenges and the latest
        // verification together so no stale controlled-query marker survives.
        endpoint_db::delete_challenges_on_conn(&mut tx, worker.household_id, worker.gateway_id)
            .await?;
        Uuid::new_v4()
    };

    let mut stored_endpoints = body.endpoints.clone();
    dto::canonicalize_endpoints(&mut stored_endpoints)?;
    let endpoints =
        serde_json::to_value(&stored_endpoints).map_err(|e| ApiError::Internal(e.into()))?;
    endpoint_db::upsert_report_on_conn(
        &mut tx,
        worker.household_id,
        worker.gateway_id,
        worker.id,
        report_id,
        body.boot_id,
        body.observed_at,
        final_now,
        expires_at,
        body.policy_revision as i64,
        body.policy_published_at,
        &body.policy_sha256,
        &identity,
        &endpoints,
    )
    .await?;
    gateway_db::mark_credential_used(&mut tx, worker.id).await?;
    let commit_now = fresh_clock(&mut tx, now).await?;
    if credential_expiry <= commit_now || expires_at <= commit_now {
        return Err(worker_auth_error());
    }
    tx.commit().await?;

    Ok(EndpointReportOutcome {
        household_id: worker.household_id,
        gateway_id: worker.gateway_id,
        receipt: dto::EndpointReportReceipt {
            report_id,
            received_at: final_now,
            expires_at,
        },
    })
}

fn gateway_auth_command() -> &'static str {
    super::gateway_auth::COMMAND_REPORT_DNS_STATUS
}

fn report_view_from_row(row: endpoint_db::EndpointReportRow) -> ApiResult<dto::EndpointReportView> {
    let mut endpoints: Vec<dto::ActualEndpoint> =
        serde_json::from_value(row.endpoints).map_err(|e| ApiError::Internal(e.into()))?;
    dto::canonicalize_endpoints(&mut endpoints)?;
    Ok(dto::EndpointReportView {
        household_id: row.household_id,
        gateway_id: row.gateway_id,
        report_id: row.report_id,
        boot_id: row.boot_id,
        observed_at: row.observed_at,
        received_at: row.received_at,
        expires_at: row.expires_at,
        policy_revision: row.policy_revision as u64,
        policy_published_at: row.policy_published_at,
        policy_sha256: row.policy_sha256,
        endpoints,
    })
}

// All callers already hold the household lock. Preserve reads of disabled
// DNS gateways, but never synthesize an empty view for a foreign/nonexistent ID.
async fn require_dns_gateway(conn: &mut PgConnection, hid: Uuid, gid: Uuid) -> ApiResult<()> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_gateways WHERE household_id=$1 AND id=$2 AND kind='dns')")
        .bind(hid).bind(gid).fetch_one(conn).await?;
    if !exists {
        return Err(ApiError::not_found(
            "DNS gateway not found in this household",
        ));
    }
    Ok(())
}

/// Admin GET of the latest authenticated endpoint report.
pub async fn endpoints_view(
    pool: &PgPool,
    actor: Uuid,
    hid: Uuid,
    gid: Uuid,
) -> ApiResult<dto::EndpointsView> {
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    require_admin(&mut tx, hid, actor).await?;
    require_dns_gateway(&mut tx, hid, gid).await?;
    let report = endpoint_db::latest_report_on_conn(&mut tx, hid, gid)
        .await?
        .map(report_view_from_row)
        .transpose()?;
    tx.commit().await?;
    Ok(dto::EndpointsView {
        household_id: hid,
        gateway_id: gid,
        report,
    })
}

/// Admin PUT of advertised intent. Exact CAS only; no actor archive and no
/// reachability claim is stored.
pub async fn put_intent(
    pool: &PgPool,
    actor: Uuid,
    hid: Uuid,
    gid: Uuid,
    body: dto::PutAdvertisedIntentBody,
    now: DateTime<Utc>,
) -> ApiResult<dto::AdvertisedIntentView> {
    dto::validate_intent(&body.intent)?;
    if body.expected_version >= i64::MAX as u64 {
        return Err(ApiError::bad_request("expected_version is out of range"));
    }
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    require_admin(&mut tx, hid, actor).await?;
    require_dns_gateway(&mut tx, hid, gid).await?;
    let current = endpoint_db::intent_on_conn(&mut tx, hid, gid).await?;
    let next = match current {
        None if body.expected_version == 0 => 1i64,
        Some(row) if row.version == body.expected_version as i64 => row.version + 1,
        _ => return Err(ApiError::conflict("advertised intent version changed")),
    };
    let updated_at = fresh_clock(&mut tx, now).await?;
    if !endpoint_db::upsert_intent_on_conn(
        &mut tx,
        hid,
        gid,
        next,
        body.intent.transport.as_str(),
        &body.intent.target,
        body.intent.note.as_deref(),
        updated_at,
    )
    .await?
    {
        return Err(ApiError::conflict("advertised intent version changed"));
    }
    tx.commit().await?;
    Ok(dto::AdvertisedIntentView {
        household_id: hid,
        gateway_id: gid,
        version: next as u64,
        transport: body.intent.transport,
        target: body.intent.target,
        note: body.intent.note,
        updated_at,
    })
}

/// Admin status: authenticated report, advertised intent and the bounded latest
/// controlled-query marker. No verification/enforcement/installation claim.
pub async fn status(
    pool: &PgPool,
    actor: Uuid,
    hid: Uuid,
    gid: Uuid,
) -> ApiResult<dto::DnsEndpointStatusView> {
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    require_admin(&mut tx, hid, actor).await?;
    require_dns_gateway(&mut tx, hid, gid).await?;
    let report = endpoint_db::latest_report_on_conn(&mut tx, hid, gid)
        .await?
        .map(report_view_from_row)
        .transpose()?;
    let intent = endpoint_db::intent_on_conn(&mut tx, hid, gid)
        .await?
        .map(|row| {
            Ok::<_, crate::error::ApiError>(dto::AdvertisedIntentView {
                household_id: hid,
                gateway_id: gid,
                version: row.version as u64,
                transport: dto::Transport::parse(&row.transport).ok_or_else(|| {
                    ApiError::Internal(anyhow::anyhow!("stored advertised transport is invalid"))
                })?,
                target: row.target,
                note: row.note,
                updated_at: row.updated_at,
            })
        })
        .transpose()?;
    let latest = super::dns_verification_db::latest_verification_on_conn(&mut tx, hid, gid).await?;
    let raw_report = endpoint_db::latest_report_on_conn(&mut tx, hid, gid).await?;
    let now = fresh_clock(&mut tx, Utc::now()).await?;
    let verification = match latest {
        Some(row) => {
            super::dns_verification_service::live_status_on_conn(
                &mut tx,
                hid,
                gid,
                raw_report.as_ref(),
                row,
                now,
            )
            .await?
        }
        None => None,
    };
    let mut report_live_until = None;
    if let Some(raw) = raw_report.as_ref() {
        if gateway_db::lock_gateway_on_conn(&mut tx, hid, gid).await? {
            if let Some(expiry) =
                endpoint_db::credential_expiry_on_conn(&mut tx, hid, gid, raw.credential_id).await?
            {
                match validate_report_policy_on_conn(
                    &mut tx,
                    hid,
                    gid,
                    raw.policy_revision as u64,
                    raw.policy_published_at,
                    &raw.policy_sha256,
                )
                .await
                {
                    Ok(()) => report_live_until = Some(expiry.min(raw.expires_at)),
                    Err(ApiError::Conflict(_)) => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    let as_of = fresh_clock(&mut tx, now).await?;
    let verification = verification.filter(|value| value.expires_at > as_of);
    let readiness = dto::ReadinessView {
        as_of,
        reported_live: report_live_until.is_some_and(|expires| expires > as_of),
        controlled_query_live: verification.is_some(),
        verified_transport: verification.as_ref().map(|value| value.transport),
    };
    tx.commit().await?;
    Ok(dto::DnsEndpointStatusView {
        household_id: hid,
        gateway_id: gid,
        report,
        intent,
        verification,
        readiness,
    })
}
