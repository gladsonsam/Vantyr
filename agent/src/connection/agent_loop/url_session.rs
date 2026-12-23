//! Time-on-site URL sessions, emitted as `url_session` events on transitions.

use tokio::sync::oneshot;

use crate::outbound::telemetry;
use crate::permissions::{Generation, Module};
use crate::platform::types::ActiveUrl;

#[derive(Debug, Clone)]
pub(super) struct UrlSession {
    pub(super) url: String,
    pub(super) title: Option<String>,
    pub(super) browser: Option<String>,
    pub(super) user: Option<String>,
    pub(super) started_at_instant: std::time::Instant,
    pub(super) started_at_ts: i64,
    pub(super) generation: Option<Generation>,
}

pub(super) fn url_session_event_value(sess: UrlSession, ended_at_ts: i64) -> serde_json::Value {
    let duration_ms = sess
        .started_at_instant
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    crate::outbound::stamped(
        &telemetry::UrlSession {
            url: &sess.url,
            title: sess.title.as_deref(),
            browser: sess.browser.as_deref(),
            user: sess.user.as_deref(),
            started_at_ts: sess.started_at_ts,
            ended_at_ts,
            duration_ms,
        },
        sess.generation,
    )
}

/// The active tab, and the grant it was looked up under.
pub(super) type UrlSample = (Option<ActiveUrl>, Option<Generation>);

/// A lookup of the active browser tab that has not answered yet.
#[derive(Debug)]
struct Lookup {
    answer: oneshot::Receiver<Option<ActiveUrl>>,
    /// The grant the lookup was made under.
    generation: Option<Generation>,
}

/// Time-on-site tracking for the active browser tab.
#[derive(Default)]
pub(super) struct UrlTracker {
    /// The open time-on-site session, if any.
    session: Option<UrlSession>,
    /// Set while AFK: no session is open and none starts until activity.
    pub(super) blocked_by_afk: bool,
    /// Last live `url` sample queued, so only changes are sent.
    last_live_key: Option<String>,
    lookup: Option<Lookup>,
}

impl UrlTracker {
    /// Forget the open session and the last live sample (grant revoked).
    pub(super) fn reset(&mut self) {
        self.session = None;
        self.last_live_key = None;
    }

    /// Close the open session, if any, as a `url_session` event.
    pub(super) fn end_session(&mut self, pending_events: &mut Vec<serde_json::Value>) {
        if let Some(prev) = self.session.take() {
            let now_ts = crate::unix_timestamp_secs() as i64;
            pending_events.push(url_session_event_value(prev, now_ts));
        }
    }

    /// Start looking up the active browser URL; [`Self::looked_up`] has the answer. The
    /// browser can take a while to answer, so nothing here waits for it.
    pub(super) fn start_lookup(&mut self) {
        if self.lookup.is_some() {
            return;
        }
        // Without a grant, or while AFK, the dropped reply reads as "no tab".
        let generation = if self.blocked_by_afk {
            None
        } else {
            Generation::capture_cached(Module::BrowserUrls)
        };
        let (reply, answer) = oneshot::channel();
        if generation.is_some() {
            crate::platform::url_provider::lookup_active_url(reply);
        }
        self.lookup = Some(Lookup { answer, generation });
    }

    /// The active tab, once a started lookup answers. Cancel-safe.
    pub(super) async fn looked_up(&mut self) -> UrlSample {
        let Some(lookup) = self.lookup.as_mut() else {
            return std::future::pending().await;
        };
        // A dropped reply means there is no tab.
        let active = (&mut lookup.answer).await.ok().flatten();
        let generation = lookup.generation;
        self.lookup = None;
        (active, generation)
    }

    /// Take a [`Self::looked_up`] answer into account, unless its grant has gone or the
    /// user went AFK meanwhile.
    pub(super) fn on_lookup(
        &mut self,
        (active, generation): UrlSample,
        active_user: Option<&str>,
        pending_events: &mut Vec<serde_json::Value>,
    ) {
        if self
            .session
            .as_ref()
            .is_some_and(|s| !s.generation.is_some_and(|g| g.valid()))
        {
            self.reset();
        }
        let active =
            active.filter(|_| !self.blocked_by_afk && generation.is_some_and(|g| g.valid()));
        self.observe(active, generation, active_user, pending_events);
    }

    /// Open/close time-on-site sessions on transitions and queue a live `url` event when
    /// the tab changes.
    fn observe(
        &mut self,
        active: Option<ActiveUrl>,
        generation: Option<Generation>,
        active_user: Option<&str>,
        pending_events: &mut Vec<serde_json::Value>,
    ) {
        let now = crate::unix_timestamp_secs();
        if self.session.as_ref().map(|s| &s.url) != active.as_ref().map(|a| &a.url) {
            self.end_session(pending_events);
            self.session = active.as_ref().map(|info| UrlSession {
                generation,
                url: info.url.clone(),
                title: (!info.title.trim().is_empty()).then(|| info.title.clone()),
                browser: Some(info.browser_name.clone()),
                user: active_user.map(str::to_owned),
                started_at_instant: std::time::Instant::now(),
                started_at_ts: now as i64,
            });
        }

        // Live URL sample for dashboard + `url_visits` (sessions use `url_session`).
        // Only emit when the URL changes to save WAN bandwidth.
        let Some(info) = active else {
            self.last_live_key = None;
            return;
        };
        let key = format!("{}\n{}\n{}", info.url, info.title, info.browser_name);
        if self.last_live_key.as_deref() != Some(key.as_str()) {
            self.last_live_key = Some(key);
            pending_events.push(crate::outbound::stamped(
                &telemetry::Url {
                    url: &info.url,
                    title: &info.title,
                    browser: &info.browser_name,
                    ts: now,
                    user: active_user,
                },
                generation,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str, title: &str) -> Option<ActiveUrl> {
        Some(ActiveUrl {
            url: url.into(),
            title: title.into(),
            browser_name: "Browser".into(),
        })
    }

    #[test]
    fn events_are_queued_only_when_the_tab_changes() {
        let generation = Some(Generation {
            module: Module::BrowserUrls,
            revision: 1,
        });
        let mut tracker = UrlTracker::default();
        let mut kinds = |active| {
            let mut events = Vec::new();
            tracker.observe(active, generation, Some("me"), &mut events);
            events
                .iter()
                .map(|e| {
                    format!(
                        "{} {}",
                        e["type"].as_str().unwrap(),
                        e["url"].as_str().unwrap()
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(tab("a.com", "A")), ["url a.com"]);
        assert!(kinds(tab("a.com", "A")).is_empty());
        assert_eq!(kinds(tab("a.com", "A (1)")), ["url a.com"]);
        assert_eq!(kinds(tab("b.com", "B")), ["url_session a.com", "url b.com"]);
        assert_eq!(kinds(None), ["url_session b.com"]);
        assert!(kinds(None).is_empty());
        assert_eq!(kinds(tab("b.com", "B")), ["url b.com"]);
    }

    #[tokio::test]
    async fn a_lookup_survives_a_cancelled_wait_and_is_answered_once() {
        let (reply, answer) = oneshot::channel();
        let mut tracker = UrlTracker {
            lookup: Some(Lookup {
                answer,
                generation: None,
            }),
            ..UrlTracker::default()
        };
        tokio::select! {
            biased;
            _ = tracker.looked_up() => panic!("not answered yet"),
            () = std::future::ready(()) => {}
        }
        reply.send(tab("a.com", "A")).unwrap();
        let (active, _) = tracker.looked_up().await;
        assert_eq!(active.unwrap().url, "a.com");
        assert!(tracker.lookup.is_none());
    }

    #[test]
    fn an_answer_arriving_while_afk_is_ignored() {
        let mut tracker = UrlTracker {
            blocked_by_afk: true,
            ..UrlTracker::default()
        };
        let mut events = Vec::new();
        tracker.on_lookup((tab("a.com", "A"), None), None, &mut events);
        assert!(events.is_empty());
        assert!(tracker.session.is_none());
    }
}
