//! App-owned upload through the existing scoped ingest/retention/alert service.
//! No new history store, public authority, parent token or policy pull.
use std::{
    collections::{HashSet, VecDeque},
    fs,
};

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sqlx::PgPool;
use uuid::Uuid;
use vantyr_network_proxy::observations::{HttpVisibility, ProxyObservations};

use super::{
    db, gateway_auth, gateway_db,
    home_proxy_pki::{self, HomeCertificates},
    proxy_events_dto::{self as dto, EventBatchBody, FilterSource, ProxyEventDto},
    proxy_events_service,
};

const CAPACITY: usize = 512;
const SEEN_CAPACITY: usize = CAPACITY * 2;

// Serialized only to the private app directory, never an API response or log.
// The DNS container cannot read this volume. One fixed credential row survives
// restarts; renewal cannot grow a credential history or gain another command.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    home: Uuid,
    gateway: Uuid,
    credential: Uuid,
    #[serde(serialize_with = "write_secret", deserialize_with = "read_secret")]
    secret: SecretString,
}
fn write_secret<S: Serializer>(secret: &SecretString, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.expose_secret())
}
fn read_secret<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SecretString, D::Error> {
    String::deserialize(deserializer).map(SecretString::from)
}

#[derive(Clone, Default, Serialize)]
pub(crate) struct Status {
    pub last_saved_at: Option<DateTime<Utc>>,
    pub pending: usize,
    pub known_unsaved: u64,
    pub needs_attention: bool,
    pub history_complete: bool,
}

pub(super) struct Reporter {
    identity: Identity,
    instance: Uuid,
    seen: HashSet<Uuid>,
    seen_order: VecDeque<Uuid>,
    queue: VecDeque<ProxyEventDto>,
    pending: Option<EventBatchBody>,
    status: Status,
}

impl Reporter {
    pub fn open(certificates: &HomeCertificates) -> Result<Self> {
        let (directory, home) = certificates.activity_storage();
        let path = directory.join("activity.credential.json");
        if !path.try_exists()? {
            let identity = Identity {
                home,
                gateway: Uuid::new_v4(),
                credential: Uuid::new_v4(),
                secret: SecretString::from(gateway_auth::new_secret()),
            };
            home_proxy_pki::write_new_private(&path, &serde_json::to_vec(&identity)?)?;
            fs::File::open(directory)?.sync_all()?;
        }
        let bytes = vantyr_network_pki::read_bounded_private(&path, 2048)?;
        let identity: Identity =
            serde_json::from_slice(&bytes).context("Activity connection needs attention")?;
        ensure!(
            identity.home == home && !identity.gateway.is_nil() && !identity.credential.is_nil(),
            "Activity connection belongs to another Home"
        );
        ensure!(
            vantyr_network_proxy::PresentedCredential::from_parts(
                identity.credential,
                identity.secret.expose_secret()
            )
            .is_some(),
            "Invalid activity credential"
        );
        Ok(Self {
            identity,
            instance: Uuid::new_v4(),
            seen: HashSet::new(),
            seen_order: VecDeque::new(),
            queue: VecDeque::new(),
            pending: None,
            status: Status::default(),
        })
    }

    pub fn status(&self) -> Status {
        let mut status = self.status.clone();
        status.pending =
            self.queue.len() + self.pending.as_ref().map_or(0, |batch| batch.events.len());
        status
    }
    pub fn home(&self) -> Uuid {
        self.identity.home
    }

    /// Snapshot remains available for the phone's traffic check. Stable capture
    /// UUIDs prevent repeated snapshots or an uncertain commit duplicating alerts.
    pub fn collect(&mut self, observations: &ProxyObservations) {
        let now = Utc::now();
        for event in observations.snapshot(now).events {
            if !self.seen.insert(event.event_id) {
                continue;
            }
            self.seen_order.push_back(event.event_id);
            if self.seen_order.len() > SEEN_CAPACITY {
                if let Some(id) = self.seen_order.pop_front() {
                    self.seen.remove(&id);
                }
            }
            let raw = ProxyEventDto {
                event_id: event.event_id,
                observed_at: event.at,
                device_id: event.device_id,
                reported_person_id: None,
                identity_assurance: "worker_device".into(),
                context_id: None,
                visibility: match event.visibility {
                    HttpVisibility::PlainHttp => "plain_http",
                    HttpVisibility::InspectedHttps => "inspected_https",
                    HttpVisibility::Connect => "connect",
                }
                .into(),
                method: event.method,
                origin: event.origin,
                path: event.path,
                allowed: event.allowed,
                reason_code: event.reason_code,
                response_status: event.response_status,
                policy_revision: event.policy_revision,
                filter_source: event.filter_source.map(|source| FilterSource {
                    source_id: source.source_id,
                    source_kind: source.source_kind.into(),
                    revision: source.revision,
                }),
            };
            // Apply the same privacy/shape gate before queueing. One withheld
            // path cannot poison a later batch of unrelated device requests.
            if event.household_id != self.identity.home || dto::validate_event(&raw, now).is_err() {
                self.status.known_unsaved = self.status.known_unsaved.saturating_add(1);
                continue;
            }
            if self.queue.len() + self.pending.as_ref().map_or(0, |batch| batch.events.len())
                >= CAPACITY
            {
                self.queue.pop_front();
                self.status.known_unsaved = self.status.known_unsaved.saturating_add(1);
            }
            self.queue.push_back(raw);
        }
    }

    /// Only this app's saved private capability can renew its exact existing
    /// reporting row. Explicit revocation/scope changes never get undone.
    async fn maintain(&self, pool: &PgPool) -> Result<()> {
        let identity = &self.identity;
        let mut tx = pool.begin().await?;
        db::lock_household(&mut tx, identity.home).await?;
        let gateway:Option<(Uuid,String,bool,Option<DateTime<Utc>>)> = sqlx::query_as("SELECT household_id,kind,enabled,revoked_at FROM network_gateways WHERE id=$1 FOR UPDATE")
            .bind(identity.gateway).fetch_optional(&mut *tx).await?;
        if let Some((home, kind, enabled, revoked)) = gateway {
            ensure!(
                home == identity.home && kind == "proxy" && enabled && revoked.is_none(),
                "Activity connection is disabled"
            );
            let credential = gateway_db::auth_credential_scoped(
                &mut tx,
                identity.credential,
                identity.home,
                identity.gateway,
                "proxy",
            )
            .await?
            .context("Activity credential is missing")?;
            ensure!(
                credential.revoked_at.is_none()
                    && credential.audience == gateway_auth::AUDIENCE
                    && credential.allowed_commands == [gateway_auth::COMMAND_REPORT_PROXY_EVENTS]
                    && gateway_auth::verify_secret(
                        identity.secret.expose_secret(),
                        &credential.secret_hash
                    ),
                "Activity credential changed"
            );
            let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
                .fetch_one(&mut *tx)
                .await?;
            if credential.expires_at <= now + Duration::hours(12) {
                sqlx::query("UPDATE network_gateway_credentials SET expires_at=$4 WHERE household_id=$1 AND gateway_id=$2 AND id=$3")
                    .bind(identity.home).bind(identity.gateway).bind(identity.credential).bind(now+Duration::hours(24)).execute(&mut *tx).await?;
            }
        } else {
            // Trusted app-owned intent, just like bundled DNS. Creation is
            // atomic and idempotent across a crash before its commit.
            sqlx::query("INSERT INTO network_gateways(id,household_id,kind,label) VALUES($1,$2,'proxy','Home web protection')")
                .bind(identity.gateway).bind(identity.home).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO network_gateway_credentials(id,household_id,gateway_id,kind,audience,allowed_commands,secret_hash,expires_at) VALUES($1,$2,$3,'proxy',$4,$5,$6,clock_timestamp()+INTERVAL '24 hours')")
                .bind(identity.credential).bind(identity.home).bind(identity.gateway).bind(gateway_auth::AUDIENCE)
                .bind(vec![gateway_auth::COMMAND_REPORT_PROXY_EVENTS.to_owned()]).bind(gateway_auth::hash_secret(identity.secret.expose_secret())).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Bounded progress on the existing owner's tick; no second manager,
    /// unbounded retry loop or extra connection to the public app is needed.
    pub async fn flush(&mut self, pool: &PgPool) -> Result<()> {
        if self.pending.is_none() && self.queue.is_empty() {
            return Ok(());
        }
        if let Err(error) = self.maintain(pool).await {
            self.status.needs_attention = true;
            return Err(error);
        }
        for _ in 0..CAPACITY.div_ceil(dto::MAX_EVENTS_PER_BATCH) {
            if self.pending.is_none() {
                if self.queue.is_empty() {
                    break;
                }
                self.pending = Some(EventBatchBody {
                    audience: gateway_auth::AUDIENCE.into(),
                    command: gateway_auth::COMMAND_REPORT_PROXY_EVENTS.into(),
                    household_id: self.identity.home,
                    gateway_id: self.identity.gateway,
                    kind: "proxy".into(),
                    batch_id: Uuid::new_v4(),
                    worker_instance_id: self.instance,
                    dropped_events: self.status.known_unsaved.min(i64::MAX as u64),
                    events: (0..dto::MAX_EVENTS_PER_BATCH)
                        .filter_map(|_| self.queue.pop_front())
                        .collect(),
                });
            }
            let batch = self.pending.as_ref().expect("pending activity").clone();
            let bearer = gateway_auth::format_bearer(
                self.identity.credential,
                self.identity.secret.expose_secret(),
            );
            match proxy_events_service::ingest(pool, Some(&bearer), batch, Utc::now()).await {
                Ok(_) => {
                    self.pending = None;
                    self.status.last_saved_at = Some(Utc::now());
                    self.status.needs_attention = false;
                }
                Err(error) => {
                    self.status.needs_attention = true;
                    // A removed inventory row or rejected payload must not
                    // hold unrelated future requests forever. Revocation and
                    // temporary storage failures retain the bounded batch.
                    let discard = match &error {
                        crate::error::ApiError::BadRequest(_)
                        | crate::error::ApiError::NotFound(_)
                        | crate::error::ApiError::Conflict(_) => true,
                        crate::error::ApiError::Status(code, _) => {
                            code.is_client_error()
                                && ![
                                    axum::http::StatusCode::UNAUTHORIZED,
                                    axum::http::StatusCode::FORBIDDEN,
                                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                                ]
                                .contains(code)
                        }
                        _ => false,
                    };
                    if discard {
                        self.status.known_unsaved = self.status.known_unsaved.saturating_add(
                            self.pending.take().map_or(0, |batch| batch.events.len()) as u64,
                        );
                    }
                    return Err(anyhow::anyhow!("Saving home web activity needs attention"));
                }
            }
        }
        Ok(())
    }

    pub fn timed_out(&mut self) {
        self.status.needs_attention = true;
    }
}
