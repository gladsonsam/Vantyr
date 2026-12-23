//! Trusted source-owner bridge. No client DTO, agent identity or provider I/O.
use super::network_alert_dto::*;
use super::network_alert_service::{
    self as service, PrelockedHousehold, RetainedAdmission, StoreError,
};
use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, Duration, Utc};
use sqlx::{Connection, PgConnection, Postgres, Transaction};
use std::collections::HashMap;
use uuid::Uuid;

pub(super) fn error(error: StoreError) -> ApiError {
    match error {
        StoreError::Sql(e) => e.into(),
        StoreError::Conflict(s) => ApiError::conflict(s),
        StoreError::Capacity(_) => ApiError::status(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "network event capacity reached",
        ),
        _ => ApiError::Internal(anyhow::anyhow!("network alert source boundary failed")),
    }
}
/// H -> ALL sorted binding users -> gateway. Final credential auth is still
/// performed by the existing source service AFTER this function returns.
type DnsObservationRow = (String, Option<Uuid>, DateTime<Utc>, DateTime<Utc>, bool);

pub(super) async fn lock_prefix(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    bearer: Option<&str>,
    kind: &str,
    command: &str,
) -> ApiResult<Option<PrelockedHousehold>> {
    if !conn.is_in_transaction() {
        return Err(ApiError::Internal(anyhow::anyhow!(
            "source prefix requires caller transaction"
        )));
    }
    let household: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
            .bind(hid)
            .fetch_optional(&mut *conn)
            .await?;
    if household.is_none() {
        return Ok(None);
    }
    // Reject obvious bad credentials before expanding to recipient locks.
    // This no-lock preflight NEVER authorizes success; final source auth repeats.
    let denied = || {
        ApiError::status(
            axum::http::StatusCode::UNAUTHORIZED,
            "invalid gateway credential",
        )
    };
    let (credential, secret) = super::gateway_auth::parse_bearer(bearer).ok_or_else(denied)?;
    let Some(preflight) =
        super::gateway_db::peek_auth_credential_scoped(conn, credential, hid, gid, kind).await?
    else {
        return Err(denied());
    };
    if !super::gateway_auth::verify_secret(secret, &preflight.secret_hash)
        || preflight.revoked_at.is_some()
        || preflight.gateway_revoked_at.is_some()
        || !preflight.gateway_enabled
        || preflight.expires_at <= Utc::now()
        || preflight.audience != super::gateway_auth::AUDIENCE
        || !preflight.allowed_commands.iter().any(|c| c == command)
    {
        return Err(denied());
    }
    let users = super::network_alert_db::household_user_coordinates(conn, hid).await?;
    if users.len() > 1024 {
        return Err(ApiError::status(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "network alert coordinate cap",
        ));
    }
    for user in &users {
        let live: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
                .bind(user)
                .fetch_optional(&mut *conn)
                .await?;
        if live.is_none() {
            return Err(ApiError::conflict("network alert recipient changed"));
        }
    }
    let ctx = PrelockedHousehold::after_caller_locks(conn, hid, &users)
        .await
        .map_err(error)?;
    if !super::gateway_db::lock_gateway_on_conn(conn, hid, gid).await? {
        return Ok(None);
    }
    // Credential is locked before the caller reads its fresh final-auth clock.
    if super::gateway_db::auth_credential_scoped(conn, credential, hid, gid, kind)
        .await?
        .is_none()
    {
        return Err(denied());
    }
    Ok(Some(ctx))
}

/// Noncloneable capability, bound to actual transaction and original identity.
/// Consumed once; not proof of retention (the source projection re-reads that).
pub(super) struct NovelSource {
    key: NetworkSourceKey,
    digest: String,
    transaction: String,
    used: bool,
}
impl NovelSource {
    pub(super) async fn consume(
        &mut self,
        conn: &mut PgConnection,
        input: &RetainedAdmission,
    ) -> Result<(), StoreError> {
        if self.used
            || !conn.is_in_transaction()
            || self.key != input.source_key
            || self.digest != input.payload_sha256
        {
            return Err(StoreError::Invalid("invalid novel source token"));
        }
        let tx: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *conn)
            .await?;
        if tx != self.transaction {
            return Err(StoreError::Invalid(
                "novel source token transaction changed",
            ));
        }
        let (source, gid, eid) = parts(&self.key);
        let (host, origin, path) = match &input.observation {
            RetainedObservation::Dns { host } => (host.as_str(), None, None),
            RetainedObservation::Http {
                host, origin, path, ..
            } => (
                host.as_str(),
                Some(origin.as_str()),
                match path {
                    RetainedPath::Available(v) => Some(v.as_str()),
                    _ => None,
                },
            ),
        };
        let allowed = match input.decision {
            ObservedDecision::Allowed => true,
            ObservedDecision::Blocked => false,
            ObservedDecision::Unknown => {
                return Err(StoreError::Invalid("source decision unavailable"))
            }
        };
        let present: bool = if source == "dns" {
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_dns_events WHERE household_id=$1 AND event_id=$2 AND gateway_id=$3 AND name=$4 AND observed_at=$5 AND received_at=$6 AND device_id IS NOT DISTINCT FROM $7 AND allow=$8)")
                .bind(self.key.household_id()).bind(eid).bind(input.gateway_id).bind(host).bind(input.observed_at).bind(input.received_at).bind(input.device_id).bind(allowed).fetch_one(&mut *conn).await?
        } else {
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_proxy_events WHERE household_id=$1 AND gateway_id=$2 AND event_id=$3 AND payload_sha256=$4 AND observed_at=$5 AND received_at=$6 AND device_id IS NOT DISTINCT FROM $7 AND payload->>'origin'=$8 AND ($9::text IS NULL OR payload->>'path'=$9) AND payload->>'allowed'=$10 AND expires_at>=$11)")
                .bind(self.key.household_id()).bind(gid).bind(eid).bind(&self.digest).bind(input.observed_at).bind(input.received_at).bind(input.device_id).bind(origin).bind(path).bind(if allowed {"true"} else {"false"}).bind(input.expires_at).fetch_one(&mut *conn).await?
        };
        if !present {
            return Err(StoreError::Invalid(
                "novel source is not retained or projection changed",
            ));
        }
        self.used = true;
        Ok(())
    }
}
fn parts(key: &NetworkSourceKey) -> (&'static str, Uuid, Uuid) {
    match key {
        NetworkSourceKey::Dns { event_id, .. } => ("dns", Uuid::nil(), *event_id),
        NetworkSourceKey::Proxy {
            gateway_id,
            event_id,
            ..
        } => ("proxy", *gateway_id, *event_id),
    }
}
/// One source observation asking to be stored.
pub(super) struct Candidate {
    pub key: NetworkSourceKey,
    pub digest: String,
    pub observed: DateTime<Utc>,
}

pub(super) async fn reserve(
    conn: &mut PgConnection,
    key: NetworkSourceKey,
    digest: &str,
    observed: DateTime<Utc>,
    now: DateTime<Utc>,
) -> ApiResult<Option<NovelSource>> {
    let candidate = Candidate {
        key,
        digest: digest.to_owned(),
        observed,
    };
    Ok(reserve_all(conn, vec![candidate], now)
        .await?
        .pop()
        .flatten())
}

/// Reserve before source insert, under H. Existing rows without guard are
/// honest cutover legacy, NEVER novel/backfilled alerts. None means duplicate.
/// The candidates come from one gateway's batch and have distinct event ids.
pub(super) async fn reserve_all(
    conn: &mut PgConnection,
    candidates: Vec<Candidate>,
    now: DateTime<Utc>,
) -> ApiResult<Vec<Option<NovelSource>>> {
    if !conn.is_in_transaction() {
        return Err(ApiError::Internal(anyhow::anyhow!(
            "source reservation requires caller transaction"
        )));
    }
    let Some(first) = candidates.first() else {
        return Ok(Vec::new());
    };
    let hid = first.key.household_id();
    let (source, gid, _) = parts(&first.key);
    if hid.is_nil() {
        return Err(ApiError::bad_request("invalid source household"));
    }
    let mut ids = Vec::with_capacity(candidates.len());
    for candidate in &candidates {
        let (kind, gateway, eid) = parts(&candidate.key);
        if candidate.key.household_id() != hid || kind != source || gateway != gid {
            return Err(ApiError::Internal(anyhow::anyhow!(
                "source reservation mixes origins"
            )));
        }
        if candidate.observed < now - Duration::days(30)
            || candidate.observed > now + Duration::seconds(60)
            || candidate.digest.len() != 64
            || !candidate
                .digest
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(ApiError::bad_request("invalid source identity boundary"));
        }
        ids.push(eid);
    }
    // Only expired identity may be removed; never evict an eligible guard.
    sqlx::query("DELETE FROM network_alert_admissions WHERE household_id=$1 AND source=$2 AND source_gateway=$3 AND event_id=ANY($4) AND dedupe_until<=$5")
        .bind(hid).bind(source).bind(gid).bind(&ids).bind(now).execute(&mut *conn).await?;
    let prior: Vec<(Uuid, Option<String>, String)> = sqlx::query_as("SELECT event_id,payload_sha256,digest_kind FROM network_alert_admissions WHERE household_id=$1 AND source=$2 AND source_gateway=$3 AND event_id=ANY($4)")
        .bind(hid).bind(source).bind(gid).bind(&ids).fetch_all(&mut *conn).await?;
    let prior: HashMap<_, _> = prior
        .into_iter()
        .map(|(eid, hash, kind)| (eid, (hash, kind)))
        .collect();
    let legacy: Vec<(Uuid, DateTime<Utc>, Option<String>)> = if source == "dns" {
        sqlx::query_as("SELECT event_id,observed_at,NULL::text FROM network_dns_events WHERE household_id=$1 AND event_id=ANY($2)").bind(hid).bind(&ids).fetch_all(&mut *conn).await?
    } else {
        sqlx::query_as("SELECT event_id,observed_at,payload_sha256 FROM network_proxy_events WHERE household_id=$1 AND gateway_id=$2 AND event_id=ANY($3)").bind(hid).bind(gid).bind(&ids).fetch_all(&mut *conn).await?
    };
    let legacy: HashMap<_, _> = legacy
        .into_iter()
        .map(|(eid, stamp, hash)| (eid, (stamp, hash)))
        .collect();

    let changed = || ApiError::conflict("event_id already has a different payload");
    let lifetime = service::guard_lifetime(source);
    let mut novel = Vec::with_capacity(candidates.len());
    let mut guard_ids = Vec::new();
    let mut guard_hashes = Vec::new();
    let mut guard_stamps = Vec::new();
    let mut guard_kinds = Vec::new();
    for (eid, candidate) in ids.iter().zip(&candidates) {
        let digest = candidate.digest.as_str();
        if let Some((hash, kind)) = prior.get(eid) {
            if kind != "legacy_dns_unknown" && hash.as_deref() != Some(digest) {
                return Err(changed());
            }
            novel.push(false);
            continue;
        }
        let stored = legacy.get(eid);
        if let Some((_, Some(hash))) = stored {
            if hash != digest {
                return Err(changed());
            }
        }
        novel.push(stored.is_none());
        let (stamp, hash) = match stored {
            Some((stamp, hash)) => (*stamp, hash.clone()),
            None => (candidate.observed, Some(candidate.digest.clone())),
        };
        if stamp + lifetime > now {
            guard_ids.push(*eid);
            guard_hashes.push(hash);
            guard_stamps.push(stamp);
            guard_kinds.push(match (source, stored) {
                ("dns", Some(_)) => "legacy_dns_unknown",
                ("dns", None) => "dns_typed_v1",
                _ => "proxy_instance_v1",
            });
        }
    }
    if !guard_ids.is_empty() {
        // DNS guards are pruned after the ingest has committed, not on every batch.
        if source == "proxy" {
            super::network_alert_db::prune_expired_admissions(conn, hid, source, now).await?;
        }
        let count: i64 =
            sqlx::query_scalar("SELECT admissions FROM network_alert_usage WHERE household_id=$1")
                .bind(hid)
                .fetch_one(&mut *conn)
                .await?;
        if count + guard_ids.len() as i64 > service::MAX_ADMISSIONS {
            return Err(ApiError::status(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "network event replay guard cap",
            ));
        }
        sqlx::query("INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind) SELECT $1,$2,$3,g.event_id,g.hash,g.stamp,g.stamp+interval '2592060 seconds',g.kind FROM unnest($4::uuid[],$5::text[],$6::timestamptz[],$7::text[]) AS g(event_id,hash,stamp,kind)")
            .bind(hid).bind(source).bind(gid).bind(&guard_ids).bind(&guard_hashes).bind(&guard_stamps).bind(&guard_kinds).execute(&mut *conn).await?;
    }
    let transaction: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(conn)
        .await?;
    Ok(candidates
        .into_iter()
        .zip(novel)
        .map(|(candidate, novel)| {
            novel.then(|| NovelSource {
                key: candidate.key,
                digest: candidate.digest,
                transaction: transaction.clone(),
                used: false,
            })
        })
        .collect())
}

pub(super) async fn evaluate_dns(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    mut token: NovelSource,
    gateway: Uuid,
    days: i64,
    now: DateTime<Utc>,
) -> ApiResult<()> {
    let (_, _, eid) = parts(&token.key);
    if eid.is_nil() {
        return Ok(());
    }
    let row:Option<DnsObservationRow>=sqlx::query_as("SELECT name,device_id,observed_at,received_at,allow FROM network_dns_events WHERE household_id=$1 AND event_id=$2 AND name IS NOT NULL AND allow IS NOT NULL")
        .bind(token.key.household_id()).bind(eid).fetch_optional(&mut **tx).await?;
    let Some((host, device, observed, received, allowed)) = row else {
        return Ok(());
    };
    if device.is_some_and(|id| id.is_nil()) {
        return Ok(());
    }
    // Too late to have a replay guard, so it cannot be alerted on exactly once.
    if observed + service::guard_lifetime("dns") <= now {
        return Ok(());
    }
    let deadline = observed + Duration::days(days);
    if deadline <= now {
        return Ok(());
    }
    let Some(observation) = super::network_alert_observation::dns(&host) else {
        return Ok(());
    };
    let category = super::network_alert_catalog::classify(tx, &host, None).await?;
    let input = RetainedAdmission {
        source_key: token.key.clone(),
        gateway_id: gateway,
        device_id: device,
        observation,
        decision: if allowed {
            ObservedDecision::Allowed
        } else {
            ObservedDecision::Blocked
        },
        category,
        observed_at: observed,
        received_at: received,
        expires_at: deadline,
        payload_sha256: token.digest.clone(),
    };
    service::admit_reserved_observation(tx, ctx, &mut token, &input, now)
        .await
        .map_err(error)?;
    Ok(())
}
pub(super) async fn evaluate_proxy(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    mut token: NovelSource,
    now: DateTime<Utc>,
) -> ApiResult<()> {
    let (_, gid, eid) = parts(&token.key);
    let row:Option<(serde_json::Value,DateTime<Utc>,DateTime<Utc>)>=sqlx::query_as("SELECT payload,received_at,expires_at FROM network_proxy_events WHERE household_id=$1 AND gateway_id=$2 AND event_id=$3")
        .bind(token.key.household_id()).bind(gid).bind(eid).fetch_optional(&mut **tx).await?;
    let Some((payload, received, deadline)) = row else {
        return Ok(());
    };
    if deadline <= now {
        return Ok(());
    }
    let retained: super::proxy_events_dto::ValidEvent = serde_json::from_value(payload)
        .map_err(|_| ApiError::Internal(anyhow::anyhow!("invalid persisted proxy observation")))?;
    let Some(observation) = super::network_alert_observation::proxy(
        &retained.origin,
        &retained.path,
        &retained.visibility,
    ) else {
        return Ok(());
    };
    let (host, url) = super::network_alert_observation::host_url(&observation);
    let category = super::network_alert_catalog::classify(tx, host, url.as_deref()).await?;
    let input = RetainedAdmission {
        source_key: token.key.clone(),
        gateway_id: gid,
        device_id: Some(retained.device_id),
        observation,
        decision: if retained.allowed {
            ObservedDecision::Allowed
        } else {
            ObservedDecision::Blocked
        },
        category,
        observed_at: retained.observed_at,
        received_at: received,
        expires_at: deadline,
        payload_sha256: token.digest.clone(),
    };
    service::admit_reserved_observation(tx, ctx, &mut token, &input, now)
        .await
        .map_err(error)?;
    Ok(())
}
