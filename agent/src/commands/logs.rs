//! Log viewer commands: list the readable log sources and tail one of them.

use std::path::PathBuf;

use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::protocol::{ListLogSources, ReadLogTail};
use super::send_reply;
use crate::outbound::replies::{LogSources, LogTail};
use crate::permissions::Generation;

/// Maps a log's id to its file. It also decides which logs this process offers at all.
pub(crate) type ResolveLog = fn(&str) -> Result<PathBuf, String>;

pub(crate) fn list_log_sources(
    cmd: ListLogSources,
    generation: Option<Generation>,
    out_tx: mpsc::Sender<Message>,
    resolve: ResolveLog,
) {
    let request_id = cmd.request_id.trim().to_string();
    if request_id.is_empty() {
        return;
    }
    let out = out_tx;
    crate::permissions::spawn_for_command(generation, async move {
        let sources: Vec<serde_json::Value> = crate::host::log_sources::list_log_sources()
            .into_iter()
            .filter(|source| resolve(&source.id).is_ok())
            .filter_map(|s| serde_json::to_value(s).ok())
            .collect();

        let reply = LogSources {
            request_id: &request_id,
            sources: &sources,
        };
        send_reply(&out, generation, &reply).await;
    });
}

pub(crate) fn read_log_tail(
    cmd: ReadLogTail,
    generation: Option<Generation>,
    out_tx: mpsc::Sender<Message>,
    resolve: ResolveLog,
) {
    const MAX_LOG_KIND_CHARS: usize = 64;
    const MAX_KB_DEFAULT: u32 = 512;
    const MAX_KB_LIMIT: u32 = 2048;

    let request_id = cmd.request_id.trim().to_string();
    if request_id.is_empty() {
        return;
    }
    let kind = cmd
        .kind
        .as_deref()
        .unwrap_or("local_agent")
        .trim()
        .chars()
        .take(MAX_LOG_KIND_CHARS)
        .collect::<String>();
    if kind.is_empty() {
        return;
    }
    let max_kb = cmd
        .max_kb
        .map_or(MAX_KB_DEFAULT, |u| u as u32)
        .min(MAX_KB_LIMIT);
    let max_bytes = (max_kb as usize).saturating_mul(1024);

    let out = out_tx;
    crate::permissions::spawn_for_command(generation, async move {
        let path = match resolve(kind.as_str()) {
            Ok(p) => p,
            Err(e) => {
                let reply = LogTail {
                    request_id: &request_id,
                    kind: &kind,
                    text: &format!("(Could not resolve log source: {e})"),
                };
                send_reply(&out, generation, &reply).await;
                return;
            }
        };

        let read_res = tokio::task::spawn_blocking(move || {
            match crate::host::log_sources::read_log_tail_display(&path, max_bytes) {
                Ok(s) => s,
                Err(e) => format!("(Could not read log: {e})"),
            }
        })
        .await;

        let text = match read_res {
            Ok(s) => s,
            Err(e) => format!("(Log read task failed: {e})"),
        };

        let reply = LogTail {
            request_id: &request_id,
            kind: &kind,
            text: &text,
        };
        send_reply(&out, generation, &reply).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn only_local(kind: &str) -> Result<PathBuf, String> {
        match kind {
            "local_agent" => Ok(PathBuf::from("/nonexistent/vantyr-test.log")),
            _ => Err(format!("unknown log source: {kind}")),
        }
    }

    async fn reply(rx: &mut mpsc::Receiver<Message>) -> serde_json::Value {
        let Some(Message::Text(text)) = rx.recv().await else {
            panic!("expected a text reply")
        };
        serde_json::from_str(&text).unwrap()
    }

    #[tokio::test]
    async fn only_logs_the_resolver_knows_are_listed_or_read() {
        let (tx, mut rx) = mpsc::channel(4);
        list_log_sources(ListLogSources::new("a"), None, tx.clone(), only_local);
        let sources = reply(&mut rx).await["sources"].clone();
        let ids: Vec<_> = sources
            .as_array()
            .unwrap()
            .iter()
            .map(|source| &source["id"])
            .collect();
        assert_eq!(ids, ["local_agent"]);

        read_log_tail(
            ReadLogTail::new("b", "env", 1),
            None,
            tx.clone(),
            only_local,
        );
        let text = reply(&mut rx).await["text"].clone();
        assert!(text.as_str().unwrap().contains("unknown log source: env"));
        read_log_tail(
            ReadLogTail::new("c", "local_agent", 1),
            None,
            tx,
            only_local,
        );
        let text = reply(&mut rx).await["text"].clone();
        assert!(text.as_str().unwrap().contains("vantyr-test.log"));
    }
}
