//! Dashboard version / update metadata (GitHub + agent manifest).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use parking_lot::Mutex;
use serde::Deserialize;

use crate::state::AppState;

// ─── Versions (server + latest GitHub release + agent updater manifest) ─────

/// Public Vantyr repo (server Docker workflow tags `ghcr.io/.../server` from these releases).
const VANTYR_GITHUB_REPO: &str = "gladsonsam/Vantyr";
const VANTYR_RELEASES_URL: &str = "https://github.com/gladsonsam/Vantyr/releases";

#[derive(Deserialize)]
pub struct LatestAgentJson {
    version: String,
}

#[derive(Deserialize)]
pub struct GitHubLatestRelease {
    tag_name: String,
}

/// Avoid hammering GitHub on every dashboard poll; multiple users share this process-local cache.
static SETTINGS_VERSION_CACHE: Mutex<Option<(Instant, serde_json::Value)>> = Mutex::new(None);
/// Keep dashboard/settings version checks reasonably fresh without hammering GitHub.
const SETTINGS_VERSION_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// One background refresh at a time.
static REFRESHING: AtomicBool = AtomicBool::new(false);

async fn fetch_latest_agent_version() -> Option<String> {
    let url = "https://github.com/gladsonsam/Vantyr/releases/latest/download/latest.json";
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.json::<LatestAgentJson>().await.ok()?;
    let v = body.version.trim().trim_start_matches('v').to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

async fn fetch_latest_github_release_version() -> Option<String> {
    let url = format!("https://api.github.com/repos/{VANTYR_GITHUB_REPO}/releases/latest");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let resp = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "vantyr-server/version-check")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.json::<GitHubLatestRelease>().await.ok()?;
    let v = body.tag_name.trim().trim_start_matches('v').to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

fn semver_is_newer(latest: &str, current: &str) -> bool {
    match (
        semver::Version::parse(latest),
        semver::Version::parse(current),
    ) {
        (Ok(l), Ok(c)) => l > c,
        _ => false,
    }
}

#[derive(Deserialize, Default)]
pub struct SettingsVersionQuery {
    /// When true, skip process-local cache and fetch GitHub (and agent manifest) again.
    #[serde(default)]
    nocache: bool,
}

async fn build_settings_version_json() -> serde_json::Value {
    let server_version = env!("CARGO_PKG_VERSION").to_string();
    let (latest_server_release, latest_agent_version) = tokio::join!(
        fetch_latest_github_release_version(),
        fetch_latest_agent_version(),
    );
    let server_update_available = latest_server_release
        .as_deref()
        .is_some_and(|l| semver_is_newer(l, server_version.as_str()));

    serde_json::json!({
        "server_version": server_version,
        "latest_server_release": latest_server_release,
        "server_update_available": server_update_available,
        "latest_agent_version": latest_agent_version,
        "releases_url": VANTYR_RELEASES_URL,
    })
}

async fn refresh() -> serde_json::Value {
    let mut body = build_settings_version_json().await;
    let mut cache = SETTINGS_VERSION_CACHE.lock();
    if let Some((_, known)) = cache.as_ref() {
        keep_known_releases(&mut body, known);
    }
    *cache = Some((Instant::now(), body.clone()));
    body
}

/// GitHub being out of reach for a moment does not make the last known release unknown.
fn keep_known_releases(body: &mut serde_json::Value, known: &serde_json::Value) {
    if body["latest_server_release"].is_null() {
        body["latest_server_release"] = known["latest_server_release"].clone();
        body["server_update_available"] = known["server_update_available"].clone();
    }
    if body["latest_agent_version"].is_null() {
        body["latest_agent_version"] = known["latest_agent_version"].clone();
    }
}

/// Looks for new releases without making anyone wait for GitHub.
pub fn refresh_in_background() {
    if REFRESHING.swap(true, Ordering::AcqRel) {
        return;
    }
    tokio::spawn(async {
        refresh().await;
        REFRESHING.store(false, Ordering::Release);
    });
}

/// Answers from the cache whenever there is one, however old, and refreshes an old one behind it.
/// Only an explicit check (`nocache`) or the very first request waits for GitHub.
pub async fn settings_version(
    Query(q): Query<SettingsVersionQuery>,
    State(_s): State<Arc<AppState>>,
) -> Response {
    if !q.nocache {
        let cached = SETTINGS_VERSION_CACHE.lock().clone();
        if let Some((at, body)) = cached {
            if at.elapsed() >= SETTINGS_VERSION_CACHE_TTL {
                refresh_in_background();
            }
            return Json(body).into_response();
        }
    }
    Json(refresh().await).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_check_keeps_the_last_known_releases() {
        let known = serde_json::json!({
            "latest_server_release": "1.2.0", "server_update_available": true, "latest_agent_version": "1.1.0"
        });
        let mut body = serde_json::json!({
            "latest_server_release": null, "server_update_available": false, "latest_agent_version": "1.3.0"
        });
        keep_known_releases(&mut body, &known);
        assert_eq!(body["latest_server_release"], "1.2.0");
        assert_eq!(body["server_update_available"], true);
        assert_eq!(body["latest_agent_version"], "1.3.0");
    }
}
