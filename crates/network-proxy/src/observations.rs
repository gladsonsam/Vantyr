//! Bounded in-memory HTTP observations for an explicitly operated worker.
//!
//! These records prove a request was observed and a response head was seen,
//! not that a response body completed or that all device traffic used the
//! worker. Query values, credentials, cookies, bodies and operator free-text
//! reasons are never accepted by the record constructor. History is always
//! incomplete across restarts, eviction and other unobserved traffic.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use tokio::task::JoinHandle;
use uuid::Uuid;

const MAX_EVENTS: usize = 512;
const DEFAULT_RETENTION_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpVisibility {
    PlainHttp,
    InspectedHttps,
    /// Only the CONNECT head was observed; no tunneled URL or path is known.
    Connect,
}

#[derive(Clone, Debug)]
pub struct HttpObservation {
    /// Assigned at capture and retained across uploader retries.
    pub event_id: Uuid,
    pub at: DateTime<Utc>,
    pub household_id: Uuid,
    pub device_id: Uuid,
    pub credential_id: Uuid,
    pub verified_person_id: Option<Uuid>,
    pub visibility: HttpVisibility,
    pub method: String,
    /// A validated origin, including its explicit port, with no userinfo.
    /// CONNECT-only observations use connect:// and do not claim a web URL.
    pub origin: String,
    /// Canonical encoded path only; empty for CONNECT-only observations.
    pub path: String,
    pub allowed: bool,
    pub reason_code: String,
    /// Observed list/service provenance, separate from person attribution.
    pub filter_source: Option<crate::blocking::FilterEvidence>,
    /// Only the response head was observed; this is not transfer completion.
    pub response_status: Option<u16>,
    pub policy_revision: u64,
}

#[derive(Clone, Debug)]
pub struct ObservationSnapshot {
    pub events: Vec<HttpObservation>,
    pub dropped_events: u64,
    /// Expiration is counted separately from capacity drops.
    pub expired_events: u64,
    pub history_complete: bool,
}

#[derive(Default)]
struct State {
    closed: bool,
    events: VecDeque<HttpObservation>,
    dropped: u64,
    expired: u64,
}

/// No disk persistence or HTTP endpoint is exposed here. The owning service
/// must authenticate and scope access before returning this evidence to users.
#[derive(Clone)]
pub struct ProxyObservations {
    state: Arc<Mutex<State>>,
    retention_secs: i64,
}

/// Transferred from startup to process cleanup. Expiry continues until
/// producers drain, then cleanup seals/discards the store and joins the task.
pub(crate) struct ObservationPruner {
    task: Option<JoinHandle<()>>,
    transferred: bool,
    observations: ProxyObservations,
}

impl ObservationPruner {
    pub(crate) fn into_task(mut self) -> JoinHandle<()> {
        let task = self.task.take().expect("pruner task is owned");
        self.transferred = true;
        task
    }

    #[cfg(test)]
    pub(crate) async fn stop(&mut self) {
        if let Some(task) = self.task.as_mut() {
            task.abort();
            let _ = task.await;
        }
        self.task = None;
        self.observations.discard();
    }
}

impl Drop for ObservationPruner {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if !self.transferred {
            self.observations.discard();
        }
    }
}

impl Default for ProxyObservations {
    fn default() -> Self {
        Self::new(DEFAULT_RETENTION_SECS)
    }
}

impl ProxyObservations {
    pub(crate) fn start_pruner(&self) -> ObservationPruner {
        let observations = self.clone();
        let period = std::time::Duration::from_secs(self.retention_secs.clamp(1, 60) as u64);
        let task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let mut state = observations.state.lock().expect("proxy observation lock");
                purge(&mut state, Utc::now(), observations.retention_secs);
            }
        });
        ObservationPruner {
            task: Some(task),
            transferred: false,
            observations: self.clone(),
        }
    }

    pub(crate) fn close_generation(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.closed = true;
        discard_state(&mut state);
    }

    #[cfg(test)]
    pub(crate) fn retained_record_count(&self) -> usize {
        self.state
            .lock()
            .expect("proxy observation lock")
            .events
            .len()
    }

    fn discard(&self) {
        if let Ok(mut state) = self.state.lock() {
            discard_state(&mut state);
        }
    }
    /// Uses the shared policy privacy bound. Local policy currently supplies
    /// its configured default; remote policy publication remains a separate seam.
    pub(crate) fn new(retention_secs: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            retention_secs: retention_secs.clamp(
                1,
                vantyr_network_policy::store::MAX_NETWORK_EVENT_RETENTION_SECS,
            ) as i64,
        }
    }

    pub(crate) fn record(&self, event: HttpObservation, now: DateTime<Utc>) {
        // Defense in depth: event producers only pass parsed bounded fields.
        // Refuse malformed records rather than truncate an authority or leak
        // query data. Method is a fixed supported HTTP method at the producer.
        let safe_path = match event.visibility {
            HttpVisibility::Connect => {
                event.path.is_empty()
                    && event.method == "CONNECT"
                    && event.origin.starts_with("connect://")
            }
            _ => event.path.starts_with('/'),
        };
        let safe = safe_path
            && event.path.len() <= 2048
            && !event.path.contains(['?', '#'])
            && event.origin.len() <= 300
            && !event.origin.contains(['@', '?', '#'])
            && event.method.len() <= 16
            && event.reason_code.len() <= 64
            && event.filter_source.as_ref().is_none_or(|source| {
                source.source_id.len() <= vantyr_network_filter::MAX_FIELD_LEN
                    && !source.source_id.bytes().any(|b| b.is_ascii_control())
                    && matches!(source.source_kind, "list" | "service")
            })
            && !event.path.bytes().any(|b| b.is_ascii_control())
            && event.at <= now;
        let mut state = self.state.lock().expect("proxy observation lock");
        purge(&mut state, now, self.retention_secs);
        if state.closed || !safe {
            state.dropped = state.dropped.saturating_add(1);
            return;
        }
        if state.events.len() == MAX_EVENTS {
            state.events.pop_front();
            state.dropped = state.dropped.saturating_add(1);
        }
        state.events.push_back(event);
    }

    pub fn snapshot(&self, now: DateTime<Utc>) -> ObservationSnapshot {
        let mut state = self.state.lock().expect("proxy observation lock");
        purge(&mut state, now, self.retention_secs);
        ObservationSnapshot {
            events: state.events.iter().cloned().collect(),
            dropped_events: state.dropped,
            expired_events: state.expired,
            history_complete: false,
        }
    }
}

fn discard_state(state: &mut State) {
    state.dropped = state.dropped.saturating_add(state.events.len() as u64);
    state.events.clear();
}

fn purge(state: &mut State, now: DateTime<Utc>, retention_secs: i64) {
    let before = state.events.len();
    state
        .events
        .retain(|event| now.signed_duration_since(event.at).num_seconds() < retention_secs);
    state.expired = state
        .expired
        .saturating_add((before - state.events.len()) as u64);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(now: DateTime<Utc>) -> HttpObservation {
        HttpObservation {
            event_id: Uuid::new_v4(),
            at: now,
            household_id: Uuid::nil(),
            device_id: Uuid::nil(),
            credential_id: Uuid::nil(),
            verified_person_id: None,
            visibility: HttpVisibility::InspectedHttps,
            method: "GET".into(),
            origin: "https://origin.test:443".into(),
            path: "/feed".into(),
            allowed: true,
            reason_code: "device_profile".into(),
            filter_source: None,
            response_status: Some(200),
            policy_revision: 1,
        }
    }
    #[test]
    fn bounds_expiration_and_incomplete_history_are_explicit() {
        let now = Utc::now();
        let observations = ProxyObservations::default();
        for _ in 0..MAX_EVENTS + 2 {
            observations.record(event(now), now);
        }
        let snapshot = observations.snapshot(now);
        assert_eq!(snapshot.events.len(), MAX_EVENTS);
        assert_eq!(snapshot.dropped_events, 2);
        assert!(!snapshot.history_complete);
        let snapshot =
            observations.snapshot(now + chrono::Duration::seconds(DEFAULT_RETENTION_SECS as i64));
        assert!(snapshot.events.is_empty());
        assert_eq!(snapshot.expired_events, MAX_EVENTS as u64);
    }
    #[test]
    fn configured_retention_can_exceed_one_day_and_is_shared_bounded() {
        let now = Utc::now();
        let observations = ProxyObservations::new(7 * 24 * 3600);
        observations.record(event(now), now);
        assert_eq!(
            observations
                .snapshot(now + chrono::Duration::days(2))
                .events
                .len(),
            1
        );
        assert!(observations
            .snapshot(now + chrono::Duration::days(7))
            .events
            .is_empty());
        assert_eq!(
            ProxyObservations::new(u64::MAX).retention_secs,
            vantyr_network_policy::store::MAX_NETWORK_EVENT_RETENTION_SECS as i64
        );
    }
    #[test]
    fn query_fragments_and_userinfo_are_never_recorded() {
        let now = Utc::now();
        let observations = ProxyObservations::default();
        let mut query = event(now);
        query.path = "/feed?token=secret".into();
        observations.record(query, now);
        let mut origin = event(now);
        origin.origin = "https://secret@origin.test/".into();
        observations.record(origin, now);
        let snapshot = observations.snapshot(now);
        assert!(snapshot.events.is_empty());
        assert_eq!(snapshot.dropped_events, 2);
    }

    #[tokio::test]
    async fn idle_records_expire_without_a_snapshot_or_new_request() {
        let now = Utc::now();
        let observations = ProxyObservations::new(1);
        observations.record(event(now), now);
        let mut pruner = observations.start_pruner();
        // Inspect raw test state, not snapshot(), which would lazily purge.
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if observations.state.lock().unwrap().events.is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("owned periodic sweep must expire idle records");
        assert_eq!(observations.state.lock().unwrap().expired, 1);
        pruner.stop().await;
        observations.record(event(Utc::now()), Utc::now());
        drop(pruner);
        assert!(observations.state.lock().unwrap().events.is_empty());
    }
}
