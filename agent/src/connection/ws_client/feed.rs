//! The server's commands on their way to whoever carries them out on this device.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::broadcast;

use super::Target;
use crate::commands::ServerCommand;

/// How many commands may wait for a slow reader.
const CAPACITY: usize = 256;

/// Broadcasts the admitted commands, and keeps the policies in force for a reader that
/// comes later: the server sends those only when it sees the device connect or changes
/// one, which can be long before a user signs in and the companion starts.
#[derive(Clone)]
pub struct CommandFeed(Arc<Shared>);

struct Shared {
    commands: broadcast::Sender<String>,
    policies: Mutex<Policies>,
}

#[derive(Default)]
struct Policies {
    /// The server, and this device's identity there, they are from.
    source: Option<Target>,
    /// The last command of each kind (`"type"`, text), in the order they came.
    latest: Vec<(String, String)>,
}

impl Default for CommandFeed {
    fn default() -> Self {
        Self(Arc::new(Shared {
            commands: broadcast::channel(CAPACITY).0,
            policies: Mutex::default(),
        }))
    }
}

impl CommandFeed {
    /// The policies in force, and every command after them. A policy is in exactly one of
    /// the two, so applying both in order ends with the latest.
    pub fn subscribe(&self) -> (Vec<String>, broadcast::Receiver<String>) {
        let policies = self.lock();
        let texts = policies.latest.iter().map(|(_, text)| text.clone());
        (texts.collect(), self.0.commands.subscribe())
    }

    /// Pass on a command whose `"type"` is `kind`.
    pub(super) fn send(&self, kind: &str, text: String) {
        // Held while sending, for the promise that `subscribe` makes.
        let mut policies = self.lock();
        if is_policy(kind) {
            policies.latest.retain(|(known, _)| known != kind);
            policies.latest.push((kind.to_owned(), text.clone()));
        }
        // Fails only while nobody listens.
        let _ = self.0.commands.send(text);
    }

    /// What follows comes from `source`. Policies of another one no longer apply.
    pub(super) fn set_source(&self, source: &Target) {
        let mut policies = self.lock();
        if policies.source.as_ref() != Some(source) {
            *policies = Policies {
                source: Some(source.clone()),
                latest: Vec::new(),
            };
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Policies> {
        self.0
            .policies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether this is a setting that stays in force, as pushed by the server's
/// `push_initial_policies`.
fn is_policy(kind: &str) -> bool {
    matches!(
        ServerCommand::from_kind(kind),
        ServerCommand::SetAutoUpdate(_)
            | ServerCommand::SetNetworkPolicy(_)
            | ServerCommand::SetInternetBlockRules(_)
            | ServerCommand::SetAppBlockRules(_)
            | ServerCommand::SetRecallSettings(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(token: &str) -> Target {
        Target {
            url: "wss://example.com/ws?name=a".into(),
            token: token.into(),
        }
    }

    fn received(commands: &mut broadcast::Receiver<String>) -> Vec<String> {
        std::iter::from_fn(|| commands.try_recv().ok()).collect()
    }

    #[test]
    fn a_later_reader_gets_the_latest_of_each_policy_in_the_order_they_came() {
        let feed = CommandFeed::default();
        let (none, mut from_the_start) = feed.subscribe();
        assert!(none.is_empty());

        let all = [
            ("set_auto_update", "update on"),
            ("set_network_policy", "network open"),
            ("set_internet_block_rules", "curfew"),
            ("start_capture", "capture"),
            ("set_app_block_rules", "apps"),
            ("set_recall_settings", "recall on"),
            ("set_network_policy", "network blocked"),
            ("set_recall_settings", "recall off"),
            ("RunScript", "script"),
            ("", "not JSON"),
        ];
        for (kind, text) in all {
            feed.send(kind, text.to_owned());
        }

        assert_eq!(
            feed.subscribe().0,
            [
                "update on",
                "curfew",
                "apps",
                "network blocked",
                "recall off"
            ]
        );
        assert_eq!(received(&mut from_the_start), all.map(|(_, text)| text));
    }

    #[test]
    fn a_policy_that_arrives_before_the_replay_comes_once_and_after_the_older_one() {
        let feed = CommandFeed::default();
        feed.send("set_recall_settings", "on".into());
        let (policies, mut commands) = feed.subscribe();
        feed.send("set_recall_settings", "off".into());

        assert_eq!(policies, ["on"]);
        assert_eq!(received(&mut commands), ["off"]);
        assert_eq!(feed.subscribe().0, ["off"]);
    }

    #[test]
    fn policies_outlive_the_connection_but_not_the_server_or_identity() {
        let feed = CommandFeed::default();
        feed.set_source(&target("t"));
        feed.send("set_auto_update", "on".into());

        // Reconnecting.
        feed.set_source(&target("t"));
        assert_eq!(feed.subscribe().0, ["on"]);

        feed.set_source(&target("other"));
        assert!(feed.subscribe().0.is_empty());
    }
}
