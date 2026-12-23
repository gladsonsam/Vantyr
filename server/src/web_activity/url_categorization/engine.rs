//! URL categorization (UT1 blacklists): import categories and enrich URL visits for analytics + alert rules.
//!
//! Design constraints:
//! - Disabled by default (no downloads, no work).
//! - When enabled, keep exactly one active release's entries in DB (overwrite on update).
//! - Categorization is async via a DB queue to keep ingest fast.

use anyhow::Result;
use futures_util::FutureExt;
use idna::domain_to_ascii;
use sqlx::PgPool;
use std::net::IpAddr;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use vantyr_network_subscriptions::{
    config::{Limits, QueryPolicy},
    error::Error as SourceError,
    transport::{ConditionalHeaders, HttpTransport, ReqwestTransport},
    url::ValidatedUrl,
};

use super::db;
use crate::agents::db as agents_db;
use crate::auth::secrets;
use crate::policy::alert_rules;
use crate::state::AppState;

/// Poll interval for the categorization queue worker.
const WORKER_POLL_MS: u64 = 750;
/// How many queued URL visits to process per batch.
const WORKER_BATCH: i64 = 250;
/// Auto-update check cadence (when enabled). Kept conservative.
const AUTO_UPDATE_INTERVAL_SECS: u64 = 6 * 60 * 60; // 6h

pub fn normalize_hostname(host: &str) -> String {
    let raw = host.trim().trim_end_matches('.').to_lowercase();
    if raw.is_empty() {
        return String::new();
    }
    domain_to_ascii(&raw).unwrap_or(raw)
}

/// True only when `raw` looks like a finished browser navigation, not omnibox typing.
///
/// `UIAutomation` reads the address bar edit control, so partial input (e.g. `anti` while
/// typing `antigravity.com`) must be ignored for URL history and analytics.
pub fn looks_like_complete_navigation_url(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    let lower = s.to_ascii_lowercase();

    // Internal / special browser destinations — never treat as partial search text.
    if lower.starts_with("chrome:")
        || lower.starts_with("edge:")
        || lower.starts_with("brave:")
        || lower.starts_with("about:")
        || lower.starts_with("file:")
        || lower.starts_with("moz-extension:")
        || lower.starts_with("devtools:")
    {
        return true;
    }

    let to_parse = if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{s}")
    };

    let Ok(u) = url::Url::parse(&to_parse) else {
        return false;
    };

    let Some(host) = u.host_str() else {
        return false;
    };

    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    if host.starts_with('[')
        && host.ends_with(']')
        && host[1..host.len() - 1].parse::<IpAddr>().is_ok()
    {
        return true;
    }
    // Reject single-label hosts (`anti`, `searchterm`) — real public sites use a registered name with a dot.
    host.contains('.')
}

pub fn extract_hostname_from_url(url: &str) -> String {
    let raw = url.trim();
    if raw.is_empty() {
        return String::new();
    }
    let href = if raw.to_lowercase().starts_with("http://")
        || raw.to_lowercase().starts_with("https://")
    {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    if let Ok(u) = url::Url::parse(&href) {
        u.host_str().map(normalize_hostname).unwrap_or_default()
    } else {
        // Fallback: take first token up to a delimiter.
        let host = raw.split(['/', ':', '?', '#']).next().unwrap_or("");
        normalize_hostname(host)
    }
}

fn suffix_candidates(hostname: &str) -> Vec<String> {
    // Example: a.b.c -> ["a.b.c","b.c","c"]
    let parts: Vec<&str> = hostname.split('.').filter(|s| !s.is_empty()).collect();
    let mut out = Vec::new();
    for i in 0..parts.len() {
        out.push(parts[i..].join("."));
    }
    out
}

/// Canonicalize only the historical default redirect to its exact same public
/// repository archive. Every other source must be a public HTTPS archive URL
/// without userinfo or query. Redirects are checked by [`redirect_target`].
pub(super) fn download_url(raw: &str) -> Result<ValidatedUrl> {
    anyhow::ensure!(raw.len() <= 2048, "category source URL exceeds its bound");
    let canonical = match raw {
        super::LEGACY_SOURCE => super::LEGACY_DIRECT_SOURCE,
        value => value,
    };
    ValidatedUrl::parse(canonical, &QueryPolicy::Reject, 512)
        .map_err(|_| anyhow::anyhow!("category_source_invalid"))
}

/// Publishers move their archive between their own servers.
const MAX_REDIRECTS: usize = 3;

/// The part of a host name its owner registered, such as `example.org` or `example.co.uk`.
/// There is no public-suffix list here, so a short second label under a country domain counts
/// as a registry. A host this cannot place (an address, `co.uk` itself) has no domain, and
/// redirects then have to stay on that host.
fn registered_domain(host: &str) -> Option<&str> {
    if host.parse::<IpAddr>().is_ok() {
        return None;
    }
    let dots: Vec<usize> = host.rmatch_indices('.').map(|(at, _)| at).collect();
    let last = *dots.first()?;
    let second_starts = dots.get(1).map_or(0, |at| at + 1);
    if host.len() - last - 1 == 2 && last - second_starts <= 3 {
        dots.get(1)?;
        return Some(&host[dots.get(2).map_or(0, |at| at + 1)..]);
    }
    Some(&host[second_starts..])
}

/// Where a redirect answer leads, if it stays with the publisher the administrator chose. The
/// result passes the same checks as a typed address, and the client only connects to public
/// addresses.
fn redirect_target(
    source: &ValidatedUrl,
    current: &ValidatedUrl,
    location: Option<&str>,
) -> Option<ValidatedUrl> {
    let next = url::Url::parse(current.as_str())
        .ok()?
        .join(location?)
        .ok()?;
    let next = download_url(next.as_str()).ok()?;
    let same_publisher = next.host() == source.host()
        || registered_domain(source.host())
            .is_some_and(|domain| registered_domain(next.host()) == Some(domain));
    (same_publisher && next.port() == source.port()).then_some(next)
}

/// Fetch the archive, or say why not in a code the settings page can explain.
async fn download_archive(
    client: &dyn HttpTransport,
    source: ValidatedUrl,
) -> Result<Vec<u8>, &'static str> {
    let mut url = source.clone();
    for _ in 0..=MAX_REDIRECTS {
        let response = client
            .get(
                &url,
                ConditionalHeaders::default(),
                super::archive::MAX_DOWNLOAD,
            )
            .await
            .map_err(|error| match error {
                SourceError::LimitExceeded(..) => "category_download_too_large",
                _ => "category_source_unreachable",
            })?;
        match response.status {
            200 => return Ok(response.body),
            301 | 302 | 303 | 307 | 308 => {
                url = redirect_target(&source, &url, response.location.as_deref())
                    .ok_or("category_source_moved")?;
            }
            404 | 410 => return Err("category_source_moved"),
            _ => return Err("category_source_unreachable"),
        }
    }
    Err("category_source_moved")
}

/// The existing settings/job rows stay authoritative. One owned PG session
/// lock serializes updates across processes and automatically releases on crash.
/// Closing its connection on drop prevents a pooled session retaining the lock.
pub async fn start_update_job(
    pool: PgPool,
    source_url: String,
    directory: PathBuf,
) -> Result<bool> {
    let mut lease = pool.acquire().await?;
    lease.close_on_drop();
    let locked = sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1,1)")
        .bind(super::IMPORT_LOCK)
        .fetch_one(&mut *lease)
        .await?;
    if !locked {
        return Ok(false);
    }
    let expected = db::settings::get_settings(&pool).await?;
    if expected.source_url != source_url {
        return Ok(false);
    }
    // Owning the live DB lease proves no older importer owns a stale marker.
    db::settings::job_reset(&pool).await?;
    db::settings::job_set(
        &pool,
        "downloading",
        0,
        None,
        Some("Downloading categories"),
    )
    .await?;
    tokio::spawn(async move {
        let _lease = lease;
        let mut phase = "category_download_failed";
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30 * 60), async {
            let url =
                download_url(&source_url).inspect_err(|_| phase = "category_source_invalid")?;
            let limits = Limits {
                request_timeout_secs: 180,
                max_concurrency: 1,
                ..Limits::default()
            };
            let client = ReqwestTransport::new(&limits, None, None)
                .map_err(|_| anyhow::anyhow!("category_download_failed"))?;
            let archive = match download_archive(&client, url).await {
                Ok(archive) => archive,
                Err(code) => {
                    phase = code;
                    anyhow::bail!(code);
                }
            };
            let bytes_done = archive.len() as i64;
            db::settings::job_set(
                &pool,
                "importing",
                bytes_done,
                Some(bytes_done),
                Some("Preparing categories"),
            )
            .await?;
            phase = "category_archive_rejected";
            let sha256 = secrets::sha256_hex_bytes(&archive);
            let prepared =
                tokio::task::spawn_blocking(move || super::archive::prepare(archive, &directory))
                    .await??;
            let rejected = prepared.rejected;
            phase = "category_import_failed";
            db::lists::activate_release(&pool, &sha256, prepared, &expected).await?;
            let message = if rejected == 0 {
                "Ready".to_owned()
            } else {
                format!("Ready; {rejected} unsupported entries skipped")
            };
            db::settings::job_set(&pool, "ready", bytes_done, Some(bytes_done), Some(&message))
                .await?;
            Ok::<(), anyhow::Error>(())
        }))
        .catch_unwind()
        .await;
        let error = match result {
            Ok(Ok(Ok(()))) => None,
            Ok(Ok(Err(_))) => Some(phase),
            Ok(Err(_)) => Some("category_update_timed_out"),
            Err(_) => Some("category_update_panicked"),
        };
        if let Some(code) = error {
            // No arbitrary provider body, archive line or URL enters saved
            // diagnostics. LKG and the import transaction remain untouched.
            let _ = db::settings::record_update_err(&pool, code).await;
            let _ = db::settings::job_set(&pool, "error", 0, None, Some(code)).await;
            tracing::warn!(code, "Category preparation failed");
        }
    });
    Ok(true)
}

/// Spawn background tasks (queue worker + optional auto-update loop).
pub fn spawn(state: Arc<AppState>) {
    let st = state.clone();
    tokio::spawn(async move {
        loop {
            let settings = match db::settings::get_settings(&st.db).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(error = %e, "url_categorization get_settings failed");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            if settings.enabled {
                break;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let st_worker = state.clone();
    tokio::spawn(async move {
        loop {
            let settings = match db::settings::get_settings(&st_worker.db).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(error = %e, "url_categorization get_settings failed");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            if !settings.enabled {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            if let Err(e) = worker_tick(&st_worker).await {
                tracing::warn!(error = %e, "url_categorization worker_tick failed");
            }
            tokio::time::sleep(Duration::from_millis(WORKER_POLL_MS)).await;
        }
    });

    tokio::spawn(async move {
        loop {
            let settings = match db::settings::get_settings(&state.db).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(error = %e, "url_categorization get_settings failed");
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
            };
            if settings.enabled && settings.auto_update {
                let _ = start_update_job(
                    state.db.clone(),
                    settings.source_url.clone(),
                    state.settings.screen_history_dir.clone(),
                )
                .await;
            }
            tokio::time::sleep(Duration::from_secs(AUTO_UPDATE_INTERVAL_SECS)).await;
        }
    });
}

async fn worker_tick(state: &Arc<AppState>) -> Result<()> {
    // Pop a batch.
    let rows = db::queue::queue_batch(&state.db, WORKER_BATCH).await?;

    if rows.is_empty() {
        return Ok(());
    }

    for r in rows {
        let db::queue::QueuedVisit {
            url_visit_id: visit_id,
            agent_id,
            ts,
            url,
            hostname: hostname_raw,
        } = r;
        let hostname = if hostname_raw.is_empty() {
            extract_hostname_from_url(&url)
        } else {
            hostname_raw
        };
        let cat = categorize_url_now(&state.db, &hostname, &url).await?;
        let category_id = cat.as_ref().map(|(id, _)| *id);

        // Persist mapping.
        db::queue::set_visit_category(&state.db, visit_id, category_id).await?;

        if let Some((cid, ref cat_key)) = cat {
            db::queue::bump_category_stats(&state.db, agent_id, cid, ts).await?;

            // Fire category-based alert rules asynchronously.
            let agent_name = agents_db::agent_name_by_id(&state.db, agent_id)
                .await
                .unwrap_or_default()
                .unwrap_or_else(|| "unknown".to_string());
            let payload = serde_json::json!({
                "url": url,
                "hostname": hostname,
                "category_id": cid,
                "category_key": cat_key,
            });
            alert_rules::on_url_category_event(state, agent_id, agent_name.as_str(), &payload)
                .await;
        }

        // Remove from queue.
        db::queue::dequeue(&state.db, visit_id).await?;
    }

    Ok(())
}

/// Absolute form used for URL-prefix matching (`https://` is assumed when no scheme is given).
fn normalize_url_for_prefix_match(url_str: &str) -> String {
    if let Ok(u) = url::Url::parse(url_str) {
        u.to_string()
    } else {
        let href = if url_str.to_lowercase().starts_with("http://")
            || url_str.to_lowercase().starts_with("https://")
        {
            url_str.to_string()
        } else {
            format!("https://{url_str}")
        };
        href
    }
}

async fn categorize_override(
    pool: &PgPool,
    hostname: &str,
    url_str: &str,
) -> Result<Option<(i64, String)>> {
    // Domain overrides: exact or suffix via equality on candidate suffixes.
    let host = normalize_hostname(hostname);
    if !host.is_empty() {
        let suffixes = suffix_candidates(&host);
        if let Some(hit) = db::lookup::override_domain_match(pool, &suffixes).await? {
            return Ok(Some(hit));
        }
    }

    // URL prefix overrides.
    let url_norm = normalize_url_for_prefix_match(url_str);
    db::lookup::override_url_match(pool, &url_norm).await
}

pub async fn categorize_url_now(
    pool: &PgPool,
    hostname: &str,
    url_str: &str,
) -> Result<Option<(i64, String)>> {
    if let Some(v) = categorize_override(pool, hostname, url_str).await? {
        return Ok(Some(v));
    }
    let host = normalize_hostname(hostname);
    if host.is_empty() {
        return Ok(None);
    }

    // 1) Domain match: any enabled category where entry equals host or suffix.
    let suffixes = suffix_candidates(&host);
    if let Some(hit) = db::lookup::domain_entry_match(pool, &suffixes).await? {
        return Ok(Some(hit));
    }

    // 2) URL prefix match (optional).
    let url_norm = normalize_url_for_prefix_match(url_str);
    db::lookup::url_entry_match(pool, &url_norm).await
}

/// Re-categorize the most recent URL sessions with the current overrides/UT1 lists.
/// Returns the number of sessions updated.
pub async fn recategorize_recent_sessions(pool: &PgPool, limit: i64) -> Result<i64> {
    // Load latest sessions and recompute category; update rows + aggregates best-effort.
    let rows = db::queue::recent_sessions(pool, limit).await?;
    let mut updated: i64 = 0;
    for (id, url, hostname) in rows {
        let cat = categorize_url_now(pool, &hostname, &url).await?;
        let category_id: Option<i64> = cat.as_ref().map(|(cid, _)| *cid);
        if db::queue::set_session_category(pool, id, category_id).await? > 0 {
            updated += 1;
        }
    }
    Ok(updated)
}

#[cfg(test)]
mod navigation_url_tests {
    use super::looks_like_complete_navigation_url;

    #[test]
    fn category_sources_are_direct_public_https_without_credentials_or_redirect_guesses() {
        let historical = super::download_url(
            "https://github.com/olbat/ut1-blacklists/archive/refs/heads/master.tar.gz",
        )
        .unwrap();
        assert_eq!(
            historical.as_str(),
            "https://codeload.github.com/olbat/ut1-blacklists/tar.gz/refs/heads/master"
        );
        for source in [
            "http://example.org/categories.tar.gz",
            "https://127.0.0.1/categories.tar.gz",
            "https://user:secret@example.org/categories.tar.gz",
            "https://example.org/categories.tar.gz?token=secret",
            "https://github.com/other/repo/archive/main.tar.gz",
        ] {
            assert!(super::download_url(source).is_err());
        }
    }

    #[test]
    fn rejects_partial_omnibox_host() {
        assert!(!looks_like_complete_navigation_url("anti"));
        assert!(!looks_like_complete_navigation_url("  anti  "));
    }

    #[test]
    fn accepts_typical_urls() {
        assert!(looks_like_complete_navigation_url(
            "https://antigravity.com/path"
        ));
        assert!(looks_like_complete_navigation_url("antigravity.com/foo"));
        assert!(looks_like_complete_navigation_url("http://localhost:8080/"));
        assert!(looks_like_complete_navigation_url("http://127.0.0.1/"));
        assert!(looks_like_complete_navigation_url("http://[::1]/"));
    }

    #[test]
    fn accepts_browser_internal_schemes() {
        assert!(looks_like_complete_navigation_url("chrome://newtab/"));
        assert!(looks_like_complete_navigation_url("about:blank"));
    }
}

#[cfg(test)]
mod download_tests {
    use super::*;
    use vantyr_network_subscriptions::transport::TransportResponse;

    const SOURCE: &str = super::super::RECOMMENDED_SOURCE;
    const MOVED_TO: &str = "https://heimdall2.ut-capitole.fr/blacklists/download/blacklists.tar.gz";

    /// Answers known addresses; anything else is a connection failure.
    struct Site(Vec<(&'static str, u16, Option<&'static str>)>);

    #[async_trait::async_trait]
    impl HttpTransport for Site {
        async fn get(
            &self,
            url: &ValidatedUrl,
            _: ConditionalHeaders,
            max: u64,
        ) -> Result<TransportResponse, SourceError> {
            let (_, status, location) = self
                .0
                .iter()
                .find(|(address, ..)| *address == url.as_str())
                .ok_or_else(|| SourceError::Transport(url.safe_display(), "refused".into()))?;
            if *status == 0 {
                return Err(SourceError::LimitExceeded(url.safe_display(), "bytes", max));
            }
            Ok(TransportResponse {
                status: *status,
                location: location.map(str::to_owned),
                body: b"archive".to_vec(),
                ..TransportResponse::default()
            })
        }
    }

    async fn download(site: Site) -> Result<Vec<u8>, &'static str> {
        download_archive(&site, download_url(SOURCE).unwrap()).await
    }

    #[tokio::test]
    async fn the_recommended_address_is_followed_to_the_publishers_other_server() {
        let site = Site(vec![(SOURCE, 302, Some(MOVED_TO)), (MOVED_TO, 200, None)]);
        assert_eq!(download(site).await.unwrap(), b"archive");
        let relative = Site(vec![
            (SOURCE, 301, Some("/new/blacklists.tar.gz")),
            (
                "https://dsi.ut-capitole.fr/new/blacklists.tar.gz",
                200,
                None,
            ),
        ]);
        assert_eq!(download(relative).await.unwrap(), b"archive");
    }

    #[tokio::test]
    async fn every_failure_has_its_own_code() {
        for (site, code) in [
            (vec![], "category_source_unreachable"),
            (vec![(SOURCE, 503, None)], "category_source_unreachable"),
            (vec![(SOURCE, 404, None)], "category_source_moved"),
            (vec![(SOURCE, 0, None)], "category_download_too_large"),
            (vec![(SOURCE, 302, None)], "category_source_moved"),
            (vec![(SOURCE, 302, Some(SOURCE))], "category_source_moved"),
        ] {
            assert_eq!(download(Site(site)).await.unwrap_err(), code);
        }
    }

    #[test]
    fn redirects_stay_https_public_and_with_the_same_publisher() {
        let source = download_url(SOURCE).unwrap();
        for location in [
            "http://heimdall2.ut-capitole.fr/a.tar.gz",
            "https://ut-capitole.fr.example.org/a.tar.gz",
            "https://evilut-capitole.fr/a.tar.gz",
            "https://127.0.0.1/a.tar.gz",
            "https://heimdall2.ut-capitole.fr:8443/a.tar.gz",
            "https://user@heimdall2.ut-capitole.fr/a.tar.gz",
            "https://heimdall2.ut-capitole.fr/a.tar.gz?next=1",
        ] {
            assert!(
                redirect_target(&source, &source, Some(location)).is_none(),
                "{location}"
            );
        }
        for (source, location) in [
            ("https://a.co.uk/l.tar.gz", "https://b.co.uk/l.tar.gz"),
            ("https://1.1.1.1/l.tar.gz", "https://8.8.1.1/l.tar.gz"),
        ] {
            let source = download_url(source).unwrap();
            assert!(redirect_target(&source, &source, Some(location)).is_none());
        }
        assert_eq!(registered_domain("a.example.co.uk"), Some("example.co.uk"));
        assert_eq!(registered_domain("a.b.example.org"), Some("example.org"));
        assert_eq!(registered_domain("example.org"), Some("example.org"));
        assert_eq!(registered_domain("co.uk"), None);
        assert_eq!(registered_domain("localhost"), None);
    }
}
