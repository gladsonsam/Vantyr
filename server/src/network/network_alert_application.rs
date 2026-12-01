//! Pool-owning application layer. H -> ALL sorted users -> exact dashboard
//! origin -> downstream. Real cookie/session+current grants; no OIDC-only gate.
use super::network_alert_dto::*;
use super::{network_alert_api_dto as dto, network_alert_db as db, network_alert_service as store};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
};
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::collections::BTreeSet;
use store::{PrelockedHousehold, StoreError, StoreResult};
use uuid::Uuid;

pub struct Principal {
    user: Uuid,
    session: i64,
    cookie_hash: String,
    csrf: String,
}
impl Principal {
    pub fn from_request(user: &AuthUser, headers: &axum::http::HeaderMap) -> ApiResult<Self> {
        let raw = crate::auth::extract_session(headers).ok_or_else(ApiError::forbidden)?;
        let session = user
            .dashboard_session_id
            .filter(|n| *n > 0)
            .ok_or_else(ApiError::forbidden)?;
        if user.user_id.is_nil() {
            return Err(ApiError::forbidden());
        }
        Ok(Self {
            user: user.user_id,
            session,
            cookie_hash: crate::auth::secrets::sha256_hex_bytes(raw.as_bytes()),
            csrf: user.csrf_token.clone(),
        })
    }
}
pub fn error(e: StoreError) -> ApiError {
    match e {
        StoreError::Invalid(s) => ApiError::bad_request(s),
        StoreError::Forbidden => ApiError::forbidden(),
        StoreError::Conflict(s) => ApiError::conflict(s),
        StoreError::Capacity(reason) => ApiError::status(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            format!("network alert capacity reached: {reason}"),
        ),
        StoreError::Sql(e) => ApiError::Internal(e.into()),
        StoreError::Encoding(e) => ApiError::Internal(e.into()),
    }
}
/// Also used by owned dispatcher. No lock after this prefix may add a user.
pub(super) async fn lock_household_users(
    conn: &mut PgConnection,
    hid: Uuid,
    extra: &[Uuid],
) -> StoreResult<PrelockedHousehold> {
    if hid.is_nil() {
        return Err(StoreError::Forbidden);
    }
    let live: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
            .bind(hid)
            .fetch_optional(&mut *conn)
            .await?;
    if live.is_none() {
        return Err(StoreError::Forbidden);
    }
    let mut users: BTreeSet<Uuid> = db::household_user_coordinates(conn, hid)
        .await?
        .into_iter()
        .collect();
    users.extend(extra.iter().copied());
    if users.len() > 1024 || users.contains(&Uuid::nil()) {
        return Err(StoreError::Capacity("alert user coordinate cap"));
    }
    for user in &users {
        let live: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
                .bind(user)
                .fetch_optional(&mut *conn)
                .await?;
        if live.is_none() {
            return Err(StoreError::Forbidden);
        }
    }
    PrelockedHousehold::after_caller_locks(conn, hid, &users.into_iter().collect::<Vec<_>>()).await
}
async fn authorize(
    conn: &mut PgConnection,
    hid: Uuid,
    p: &Principal,
    admin: bool,
    lock_origin: bool,
) -> StoreResult<DateTime<Utc>> {
    // Literal query variants: no dynamic SQL/late origin lock at final recheck.
    let row: Option<(DateTime<Utc>, String)> = if lock_origin {
        sqlx::query_as("SELECT expires_at,csrf_token FROM dashboard_sessions WHERE id=$1 AND user_id=$2 AND token_sha256_hex=$3 FOR SHARE").bind(p.session).bind(p.user).bind(&p.cookie_hash).fetch_optional(&mut *conn).await?
    } else {
        sqlx::query_as("SELECT expires_at,csrf_token FROM dashboard_sessions WHERE id=$1 AND user_id=$2 AND token_sha256_hex=$3").bind(p.session).bind(p.user).bind(&p.cookie_hash).fetch_optional(&mut *conn).await?
    };
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *conn)
        .await?;
    if !row.is_some_and(|(expiry, csrf)| expiry > now && csrf == p.csrf) {
        return Err(StoreError::Forbidden);
    }
    let permitted = if admin {
        super::authz::has_grant_on_conn(conn, p.user, hid, super::authz::NetworkGrant::Admin)
            .await?
    } else {
        db::can_read(conn, hid, p.user).await?
    };
    if !permitted {
        return Err(StoreError::Forbidden);
    }
    Ok(now)
}
async fn begin<'a>(
    pool: &'a PgPool,
    hid: Uuid,
    p: &Principal,
    extra: &[Uuid],
    admin: bool,
) -> StoreResult<(Transaction<'a, Postgres>, PrelockedHousehold)> {
    let preflight = if admin {
        super::authz::has_grant(pool, p.user, hid, super::authz::NetworkGrant::Admin).await?
    } else {
        let mut c = pool.acquire().await?;
        db::can_read(&mut c, hid, p.user).await?
    };
    if !preflight {
        return Err(StoreError::Forbidden);
    }
    let mut tx = pool.begin().await?;
    let mut users = extra.to_vec();
    users.push(p.user);
    let ctx = lock_household_users(&mut tx, hid, &users).await?;
    authorize(&mut tx, hid, p, admin, true).await?;
    Ok((tx, ctx))
}
async fn commit(
    tx: Transaction<'_, Postgres>,
    hid: Uuid,
    p: &Principal,
    admin: bool,
) -> StoreResult<()> {
    let mut tx = tx;
    authorize(&mut tx, hid, p, admin, false).await?;
    tx.commit().await?;
    Ok(())
}
fn rule_view(r: db::RuleRow) -> StoreResult<dto::RuleView> {
    let settings: NetworkRuleWrite = serde_json::from_value(r.body)?;
    validate_rule(settings.clone()).map_err(StoreError::Invalid)?;
    Ok(dto::RuleView {
        id: r.id,
        revision: r.revision,
        settings,
    })
}
type NotificationRow = (
    Uuid,
    serde_json::Value,
    DateTime<Utc>,
    String,
    String,
    String,
    String,
);

pub async fn rules(pool: &PgPool, hid: Uuid, p: &Principal) -> StoreResult<dto::RuleList> {
    let (mut tx, ctx) = begin(pool, hid, p, &[], true).await?;
    let rows = store::read_rules(&mut tx, &ctx, p.user).await?;
    let rules = rows
        .into_iter()
        .map(rule_view)
        .collect::<StoreResult<Vec<_>>>()?;
    commit(tx, hid, p, true).await?;
    Ok(dto::RuleList {
        family: AlertFamily::Network,
        rules,
        limit: 64,
    })
}
pub async fn rule(pool: &PgPool, hid: Uuid, p: &Principal, id: Uuid) -> StoreResult<dto::RuleView> {
    let (mut tx, ctx) = begin(pool, hid, p, &[], true).await?;
    let r = store::read_rule(&mut tx, &ctx, p.user, id)
        .await?
        .ok_or(StoreError::Conflict("rule absent"))?;
    let r = rule_view(r)?;
    commit(tx, hid, p, true).await?;
    Ok(r)
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct AlertCategory {
    pub key: String,
    pub label: String,
    pub enabled: bool,
}
#[derive(serde::Serialize)]
pub struct AlertCategories {
    pub classifier_enabled: bool,
    pub categories: Vec<AlertCategory>,
}
/// Exposes labels only, never classified domains, imported list contents or
/// settings writes. The matcher still requires actual server-owned evidence.
pub async fn categories(pool: &PgPool, hid: Uuid, p: &Principal) -> StoreResult<AlertCategories> {
    let (mut tx, _) = begin(pool, hid, p, &[], true).await?;
    let classifier_enabled =
        sqlx::query_scalar("SELECT enabled FROM url_categorization_settings WHERE id=1")
            .fetch_one(&mut *tx)
            .await?;
    let categories: Vec<AlertCategory> = sqlx::query_as("SELECT c.key,COALESCE(l.label_en,initcap(replace(replace(c.key,'_',' '),'-',' '))) AS label,c.enabled FROM url_categories c LEFT JOIN url_category_labels l ON l.key=c.key ORDER BY c.key LIMIT 257")
        .fetch_all(&mut *tx).await?;
    if categories.len() > 256 {
        return Err(StoreError::Capacity("category catalog cap"));
    }
    commit(tx, hid, p, true).await?;
    Ok(AlertCategories {
        classifier_enabled,
        categories,
    })
}
pub async fn save(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
    target: Option<(Uuid, i64)>,
    body: NetworkRuleWrite,
) -> StoreResult<dto::RuleView> {
    let validated = validate_rule(body.clone()).map_err(StoreError::Invalid)?;
    let (mut tx, ctx) = begin(pool, hid, p, &[], true).await?;
    let now = authorize(&mut tx, hid, p, true, false).await?;
    let (id, revision) = store::save_rule(&mut tx, &ctx, p.user, target, validated, now).await?;
    commit(tx, hid, p, true).await?;
    Ok(dto::RuleView {
        id,
        revision,
        settings: body,
    })
}
pub async fn delete(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
    id: Uuid,
    body: dto::DeleteRule,
) -> StoreResult<()> {
    let dto::DeleteRule {
        family: super::network_alert_dto::AlertFamily::Network,
        expected_revision,
    } = body;
    let (mut tx, ctx) = begin(pool, hid, p, &[], true).await?;
    store::delete_rule(&mut tx, &ctx, p.user, id, expected_revision).await?;
    commit(tx, hid, p, true).await
}
pub async fn create_binding(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
    body: dto::CreateBinding,
) -> StoreResult<Uuid> {
    let dto::CreateBinding::UserPush {
        recipient_user_id: recipient,
    } = body;
    if recipient.is_nil() {
        return Err(StoreError::Invalid("recipient must not be nil"));
    }
    let (mut tx, ctx) = begin(pool, hid, p, &[recipient], true).await?;
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_alert_bindings WHERE household_id=$1 AND recipient_user_id=$2 AND kind='user_push' AND provider_id='web_push')").bind(hid).bind(recipient).fetch_one(&mut *tx).await?;
    if exists {
        return Err(StoreError::Conflict(
            "binding already exists; disabled bindings require explicit reactivation",
        ));
    }
    let id = store::create_binding(
        &mut tx,
        &ctx,
        p.user,
        recipient,
        store::BindingDestination::UserPush,
    )
    .await?;
    commit(tx, hid, p, true).await?;
    Ok(id)
}

pub async fn bindings(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
) -> StoreResult<Vec<dto::BindingView>> {
    let (mut tx, _) = begin(pool, hid, p, &[], true).await?;
    let rows:Vec<(Uuid,Uuid,String,String,bool)>=sqlx::query_as("SELECT id,recipient_user_id,kind,provider_id,enabled FROM network_alert_bindings WHERE household_id=$1 ORDER BY id LIMIT 257").bind(hid).fetch_all(&mut *tx).await?;
    if rows.len() > 256 {
        return Err(StoreError::Capacity("binding cap"));
    }
    let rows = rows
        .into_iter()
        .map(
            |(id, recipient_user_id, kind, provider_id, enabled)| dto::BindingView {
                id,
                recipient_user_id,
                kind,
                provider_id,
                enabled,
            },
        )
        .collect();
    commit(tx, hid, p, true).await?;
    Ok(rows)
}
pub async fn disable_binding(pool: &PgPool, hid: Uuid, p: &Principal, id: Uuid) -> StoreResult<()> {
    let (mut tx, ctx) = begin(pool, hid, p, &[], true).await?;
    store::disable_binding(&mut tx, &ctx, p.user, id).await?;
    commit(tx, hid, p, true).await
}

pub async fn self_binding(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
) -> StoreResult<dto::SelfBinding> {
    let (mut tx, _) = begin(pool, hid, p, &[], false).await?;
    let binding_id=sqlx::query_scalar("SELECT id FROM network_alert_bindings WHERE household_id=$1 AND recipient_user_id=$2 AND kind='user_push' AND provider_id='web_push' AND enabled AND approved_by IS NULL AND recipient_opted_in_at IS NOT NULL")
        .bind(hid).bind(p.user).fetch_optional(&mut *tx).await?;
    commit(tx, hid, p, false).await?;
    Ok(dto::SelfBinding { binding_id })
}

/// An explicit current-user gesture enrolls this browser for network alerts.
/// A new network-only subscription never opts into the global agent broadcast.
pub async fn register_browser(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
    body: dto::RegisterBrowser,
) -> StoreResult<dto::SelfBinding> {
    if !crate::notify::network_push::valid_subscription(
        &body.endpoint,
        &body.keys.p256dh,
        &body.keys.auth,
    ) {
        return Err(StoreError::Invalid(
            "invalid browser notification subscription",
        ));
    }
    let (mut tx, _) = begin(pool, hid, p, &[], false).await?;
    let existing:Option<(Uuid,bool)>=sqlx::query_as("SELECT id,enabled FROM network_alert_bindings WHERE household_id=$1 AND recipient_user_id=$2 AND kind='user_push' AND provider_id='web_push' AND approved_by IS NULL")
        .bind(hid).bind(p.user).fetch_optional(&mut *tx).await?;
    let id = if let Some((id, enabled)) = existing {
        if !enabled {
            sqlx::query("UPDATE network_alert_outbox SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' WHERE household_id=$1 AND binding_id=$2 AND state IN ('pending','retry','sending')")
                .bind(hid).bind(id).execute(&mut *tx).await?;
            sqlx::query("UPDATE network_alert_bindings SET enabled=true,recipient_opted_in_at=clock_timestamp() WHERE household_id=$1 AND id=$2")
                .bind(hid).bind(id).execute(&mut *tx).await?;
        } else {
            sqlx::query("UPDATE network_alert_bindings SET recipient_opted_in_at=COALESCE(recipient_opted_in_at,clock_timestamp()) WHERE household_id=$1 AND id=$2").bind(hid).bind(id).execute(&mut *tx).await?;
        }
        id
    } else {
        if db::counts(&mut tx, hid).await?.bindings >= store::MAX_BINDINGS {
            return Err(StoreError::Capacity("binding cap"));
        }
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO network_alert_bindings(household_id,id,recipient_user_id,kind,provider_id,enabled,recipient_opted_in_at) VALUES($1,$2,$3,'user_push','web_push',true,clock_timestamp())")
            .bind(hid).bind(id).bind(p.user).execute(&mut *tx).await?;
        id
    };
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM web_push_subscriptions WHERE user_id=$1 AND network_notifications_opt_in AND endpoint<>$2")
        .bind(p.user).bind(&body.endpoint).fetch_one(&mut *tx).await?;
    if count >= 64 {
        return Err(StoreError::Capacity("browser notification limit"));
    }
    sqlx::query("INSERT INTO web_push_subscriptions(user_id,endpoint,p256dh,auth,network_notifications_opt_in,agent_notifications_opt_in) VALUES($1,$2,$3,$4,true,false) ON CONFLICT(endpoint) DO UPDATE SET user_id=EXCLUDED.user_id,p256dh=EXCLUDED.p256dh,auth=EXCLUDED.auth,network_notifications_opt_in=true,agent_notifications_opt_in=CASE WHEN web_push_subscriptions.user_id=EXCLUDED.user_id THEN web_push_subscriptions.agent_notifications_opt_in ELSE false END,failure_count=0")
        .bind(p.user).bind(&body.endpoint).bind(&body.keys.p256dh).bind(&body.keys.auth).execute(&mut *tx).await?;
    commit(tx, hid, p, false).await?;
    Ok(dto::SelfBinding {
        binding_id: Some(id),
    })
}

/// The encrypted push contains IDs only. Sensitive message details require the
/// SAME currently authorized recipient, browser material, rule and source.
pub async fn delivery(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
    job: Uuid,
    target: Uuid,
) -> StoreResult<dto::NotificationDetails> {
    if job.is_nil() || target.is_nil() {
        return Err(StoreError::Forbidden);
    }
    let (mut tx, _) = begin(pool, hid, p, &[], false).await?;
    let now = authorize(&mut tx, hid, p, false, false).await?;
    let row:Option<NotificationRow>=sqlx::query_as("SELECT h.id,h.payload,LEAST(h.expires_at,o.expires_at,t.expires_at) AS expires_at,t.material_sha256,s.endpoint,s.p256dh,s.auth FROM network_alert_push_targets t JOIN network_alert_outbox o ON o.household_id=t.household_id AND o.id=t.job_id JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id JOIN network_alert_bindings b ON b.household_id=o.household_id AND b.id=o.binding_id JOIN web_push_subscriptions s ON s.id=t.subscription_id AND s.material_revision=t.material_revision JOIN network_alert_rules r ON r.household_id=h.household_id AND r.id=h.rule_id JOIN network_gateways g ON g.household_id=h.household_id AND g.id=h.gateway_id WHERE t.household_id=$1 AND t.job_id=$2 AND t.id=$3 AND s.user_id=$4 AND b.recipient_user_id=$4 AND s.network_notifications_opt_in AND b.enabled AND b.recipient_opted_in_at<=h.matched_at AND b.kind='user_push' AND b.provider_id='web_push' AND b.approved_by IS NULL AND NOT t.display_revoked AND t.state IN ('sending','retry','accepted') AND (o.state NOT IN ('cancelled','expired','terminal') OR (o.state='terminal' AND t.state='accepted')) AND LEAST(h.expires_at,o.expires_at,t.expires_at)>$5 AND r.body->>'enabled'='true' AND r.body->'recipient_binding_ids' @> jsonb_build_array(b.id::text) AND g.enabled AND g.revoked_at IS NULL AND (h.device_id IS NULL OR EXISTS(SELECT 1 FROM network_devices d WHERE d.household_id=h.household_id AND d.id=h.device_id))")
        .bind(hid).bind(job).bind(target).bind(p.user).bind(now).fetch_optional(&mut *tx).await?;
    let (id, payload, expires_at, digest, endpoint, p256dh, auth) =
        row.ok_or(StoreError::Forbidden)?;
    if digest
        != crate::auth::secrets::sha256_hex_bytes(
            format!("{endpoint}\0{p256dh}\0{auth}").as_bytes(),
        )
    {
        return Err(StoreError::Forbidden);
    }
    let record = dto::decode(
        hid,
        db::HistoryRow {
            id,
            payload,
            expires_at,
        },
        dto::TargetSummary::default(),
    );
    let dto::HistoryRecord::Available { history } = record else {
        return Err(StoreError::Forbidden);
    };
    let host = match history.observation {
        RetainedObservation::Dns { host } | RetainedObservation::Http { host, .. } => host,
    };
    let details = dto::NotificationDetails {
        title: format!(
            "Vantyr: {}",
            history.rule_name.chars().take(120).collect::<String>()
        ),
        body: host,
        url: format!("/network/alerts/{hid}"),
    };
    commit(tx, hid, p, false).await?;
    Ok(details)
}
#[derive(serde::Serialize)]
pub struct HistoryPage {
    pub family: AlertFamily,
    pub rows: Vec<dto::HistoryRecord>,
    pub next: Option<(DateTime<Utc>, Uuid)>,
    pub coverage: NetworkHistoryCoverage,
    pub storage: db::StorageStatus,
}
pub async fn history(
    pool: &PgPool,
    hid: Uuid,
    p: &Principal,
    q: dto::HistoryQuery,
) -> StoreResult<HistoryPage> {
    let (at, id, limit) = q.cursor().map_err(StoreError::Invalid)?;
    let (mut tx, ctx) = begin(pool, hid, p, &[], false).await?;
    let now = authorize(&mut tx, hid, p, false, false).await?;
    let dns = super::dns_events_retention::DnsEventRetention::from_env().clamped();
    super::dns_events_db::prune_household_events(
        &mut tx,
        hid,
        now - chrono::Duration::days(dns.max_age_days),
        dns.max_per_household,
    )
    .await?;
    let secs = super::proxy_events_db::retention_secs(&mut tx, hid).await?;
    super::proxy_events_db::prune(&mut tx, hid, now, secs).await?;
    let rows = store::read_history(&mut tx, &ctx, p.user, at, id, now, limit).await?;
    let mut out = Vec::new();
    let mut next = None;
    for row in rows {
        let stamp: DateTime<Utc> = sqlx::query_scalar(
            "SELECT matched_at FROM network_alert_history WHERE household_id=$1 AND id=$2",
        )
        .bind(hid)
        .bind(row.id)
        .fetch_one(&mut *tx)
        .await?;
        next = Some((stamp, row.id));
        let summary = history_delivery_summary(&mut tx, hid, row.id).await?;
        out.push(dto::decode(hid, row, summary));
    }
    if out.len() < limit as usize {
        next = None;
    }
    let last:Option<DateTime<Utc>>=sqlx::query_scalar("SELECT max(received_at) FROM (SELECT received_at FROM network_dns_events WHERE household_id=$1 UNION ALL SELECT received_at FROM network_proxy_events WHERE household_id=$1) source").bind(hid).fetch_one(&mut *tx).await?;
    let coverage = NetworkHistoryCoverage {
        availability: ReportingAvailability::Unknown,
        last_received_at: last,
        retained_from: None,
        truncated: out.len() == limit as usize,
        completeness: ObservationCompleteness::IncompleteObservationsOnly,
        capabilities: NetworkMatchCapabilities {
            observable_path_available: true,
            server_category_provenance_available: true,
            keyword_target_limits: KeywordLimits::default(),
        },
    };
    let storage = db::storage_status(&mut tx, hid).await?;
    commit(tx, hid, p, false).await?;
    Ok(HistoryPage {
        family: AlertFamily::Network,
        rows: out,
        next,
        coverage,
        storage,
    })
}

#[derive(serde::Serialize)]
pub struct Capabilities {
    pub family: AlertFamily,
    pub can_configure: bool,
    pub can_read_history: bool,
    pub external_delivery_enabled: bool,
    pub public_key: Option<String>,
    pub max_rules: usize,
    pub max_targets_per_recipient: usize,
    pub max_retained_targets_per_household: usize,
    pub keyword_limits: KeywordLimits,
    pub global_destinations_available: bool,
    pub observation_completeness: ObservationCompleteness,
}
pub async fn capabilities(pool: &PgPool, hid: Uuid, p: &Principal) -> StoreResult<Capabilities> {
    let (mut tx, _) = begin(pool, hid, p, &[], false).await?;
    let admin =
        super::authz::has_grant_on_conn(&mut tx, p.user, hid, super::authz::NetworkGrant::Admin)
            .await?;
    commit(tx, hid, p, false).await?;
    Ok(Capabilities {
        family: AlertFamily::Network,
        can_configure: admin,
        can_read_history: true,
        external_delivery_enabled: false,
        public_key: None,
        max_rules: 64,
        max_targets_per_recipient: 64,
        max_retained_targets_per_household: 4096,
        keyword_limits: KeywordLimits::default(),
        global_destinations_available: false,
        observation_completeness: ObservationCompleteness::IncompleteObservationsOnly,
    })
}

/// Parent job and per-browser target outcomes. Accepted means push-service
/// acceptance only; neither pending nor accepted proves OS display.
async fn history_delivery_summary(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
) -> StoreResult<dto::TargetSummary> {
    Ok(sqlx::query_as("WITH jobs AS (SELECT * FROM network_alert_outbox WHERE household_id=$1 AND history_id=$2), summary AS (SELECT count(*) FILTER(WHERE NOT targets_sealed) AS jobs_without_targets,count(*) FILTER(WHERE state IN ('pending','sending')) AS pending,count(*) FILTER(WHERE state='delivered') AS delivered,count(*) FILTER(WHERE state='retry') AS retryable,count(*) FILTER(WHERE state='terminal') AS terminal,count(*) FILTER(WHERE state='cancelled') AS cancelled,count(*) FILTER(WHERE state='expired') AS expired FROM jobs), browsers AS (SELECT count(*) FILTER(WHERE t.state IN ('pending','sending','retry')) AS browsers_pending,count(*) FILTER(WHERE t.state='accepted') AS browsers_accepted,count(*) FILTER(WHERE t.state='terminal') AS browsers_failed,count(*) FILTER(WHERE t.state IN ('cancelled','expired')) AS browsers_cancelled FROM network_alert_push_targets t JOIN jobs o ON t.household_id=o.household_id AND t.job_id=o.id) SELECT * FROM summary CROSS JOIN browsers").bind(hid).bind(id).fetch_one(conn).await?)
}
