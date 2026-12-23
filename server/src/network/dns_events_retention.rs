//! Bounded age + count retention for durable DNS observations.
//!
//! Every ingest deletes a bounded batch of expired rows through the time index,
//! so its cost does not grow with the table. Finding where the count limit falls
//! means walking the index past every kept row, so that runs at most every
//! [`LIMITS_EVERY`] per household and a home can briefly hold a little more
//! than its limit. Replay guards are pruned at the same moment. The retention
//! task covers households that go idle, and saving a tighter limit deletes at
//! once. All larger deletes are split into short transactions, because ingest
//! waits on the same household lock.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use parking_lot::Mutex;
use sqlx::PgPool;
use uuid::Uuid;

use super::dns_events_db as db;

pub const DEFAULT_MAX_AGE_DAYS: i64 = 7;
/// About two days of a busy home (some 360 lookups a minute).
pub const DEFAULT_MAX_PER_HOUSEHOLD: i64 = 1_000_000;
pub const DEFAULT_MAX_BATCHES_PER_HOUSEHOLD: i64 = 1_000;
pub const MIN_MAX_AGE_DAYS: i64 = 1;
pub const MIN_MAX_PER_HOUSEHOLD: i64 = 1;
/// Matches the 30-day maximum observation age accepted at ingest.
pub const HARD_MAX_AGE_DAYS: i64 = 30;
pub const HARD_MAX_PER_HOUSEHOLD: i64 = 2_000_000;
pub const HARD_MAX_BATCHES_PER_HOUSEHOLD: i64 = 10_000;

/// Rows deleted while holding the household lock once.
const EVICT_BATCH: i64 = 2_000;
const LIMITS_EVERY: Duration = Duration::from_secs(5 * 60);
/// Batches of lookups, and of replay guards, one ingest may delete to catch up.
/// Five minutes of a busy home are about 1,800 of each.
const BATCHES_PER_INGEST: usize = 5;
/// Counting a large log is most of the cost of opening it, so the "stored" figure
/// of a log over this size may be up to a minute old.
const COUNT_CACHE_MIN: i64 = 50_000;
const COUNT_CACHE_FOR: Duration = Duration::from_secs(60);

static LIMITS_CHECKED: LazyLock<Mutex<HashMap<Uuid, Instant>>> = LazyLock::new(Mutex::default);
static STORED_COUNTS: LazyLock<Mutex<HashMap<Uuid, (Instant, i64)>>> =
    LazyLock::new(Mutex::default);

const ENV_AGE_DAYS: &str = "VANTYR_DNS_EVENT_DAYS";
const ENV_MAX_PER_HOUSEHOLD: &str = "VANTYR_DNS_EVENT_MAX";
const ENV_MAX_BATCHES: &str = "VANTYR_DNS_EVENT_BATCH_MAX";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DnsEventRetention {
    pub max_age_days: i64,
    pub max_per_household: i64,
    pub max_batches_per_household: i64,
}

impl Default for DnsEventRetention {
    fn default() -> Self {
        Self {
            max_age_days: DEFAULT_MAX_AGE_DAYS,
            max_per_household: DEFAULT_MAX_PER_HOUSEHOLD,
            max_batches_per_household: DEFAULT_MAX_BATCHES_PER_HOUSEHOLD,
        }
    }
}

fn parse_bounded(raw: &str, min: i64, hard_max: i64, field: &str) -> Result<i64, String> {
    let value: i64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("{field} must be an integer"))?;
    if !(min..=hard_max).contains(&value) {
        return Err(format!("{field} must be between {min} and {hard_max}"));
    }
    Ok(value)
}

pub fn parse_max_age_days(raw: &str) -> Result<i64, String> {
    parse_bounded(raw, MIN_MAX_AGE_DAYS, HARD_MAX_AGE_DAYS, "DNS event days")
}

pub fn parse_max_per_household(raw: &str) -> Result<i64, String> {
    parse_bounded(
        raw,
        MIN_MAX_PER_HOUSEHOLD,
        HARD_MAX_PER_HOUSEHOLD,
        "DNS events per household",
    )
}

pub fn parse_max_batches(raw: &str) -> Result<i64, String> {
    parse_bounded(
        raw,
        MIN_MAX_PER_HOUSEHOLD,
        HARD_MAX_BATCHES_PER_HOUSEHOLD,
        "DNS event batches per household",
    )
}

impl DnsEventRetention {
    pub async fn for_household(
        conn: &mut sqlx::PgConnection,
        hid: uuid::Uuid,
    ) -> sqlx::Result<Self> {
        let mut cfg = Self::from_env().clamped();
        let settings:Option<(i64,i64)>=sqlx::query_as("SELECT keep_days,max_queries FROM network_dns_retention_settings WHERE household_id=$1").bind(hid).fetch_optional(conn).await?;
        if let Some((days, count)) = settings {
            cfg.max_age_days = days.min(cfg.max_age_days);
            cfg.max_per_household = count.min(cfg.max_per_household);
        }
        Ok(cfg.clamped())
    }

    pub fn from_env() -> Self {
        let defaults = Self::default();
        let read = |key: &str, parser: fn(&str) -> Result<i64, String>, fallback: i64| {
            match std::env::var(key) {
                Ok(raw) => match parser(&raw) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(error = %e, "invalid DNS event retention; using default");
                        fallback
                    }
                },
                Err(_) => fallback,
            }
        };
        Self {
            max_age_days: read(ENV_AGE_DAYS, parse_max_age_days, defaults.max_age_days),
            max_per_household: read(
                ENV_MAX_PER_HOUSEHOLD,
                parse_max_per_household,
                defaults.max_per_household,
            ),
            max_batches_per_household: read(
                ENV_MAX_BATCHES,
                parse_max_batches,
                defaults.max_batches_per_household,
            ),
        }
    }

    pub fn clamped(self) -> Self {
        Self {
            max_age_days: self.max_age_days.clamp(MIN_MAX_AGE_DAYS, HARD_MAX_AGE_DAYS),
            max_per_household: self
                .max_per_household
                .clamp(MIN_MAX_PER_HOUSEHOLD, HARD_MAX_PER_HOUSEHOLD),
            max_batches_per_household: self
                .max_batches_per_household
                .clamp(MIN_MAX_PER_HOUSEHOLD, HARD_MAX_BATCHES_PER_HOUSEHOLD),
        }
    }

    pub fn cutoff(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        now - ChronoDuration::days(self.max_age_days)
    }
}

/// Expire old rows as part of an ingest that already holds the household lock.
pub async fn expire_on_ingest(
    conn: &mut sqlx::PgConnection,
    hid: Uuid,
    cfg: DnsEventRetention,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    super::network_alert_retention::shorten_dns(conn, hid, now, cfg.max_age_days).await?;
    db::evict_batch(conn, hid, (cfg.cutoff(now), 0), EVICT_BATCH).await?;
    Ok(())
}

/// Called after an ingest has committed. A failure is logged and retried at the
/// next check: the lookups are already stored.
pub async fn enforce_limits_if_due(pool: &PgPool, hid: Uuid) {
    {
        let mut checked = LIMITS_CHECKED.lock();
        checked.retain(|_, at| at.elapsed() < LIMITS_EVERY);
        if checked.contains_key(&hid) {
            return;
        }
        checked.insert(hid, Instant::now());
    }
    if let Err(error) = enforce(pool, hid, BATCHES_PER_INGEST).await {
        tracing::warn!(%error, "DNS lookup limit could not be applied");
    }
    if let Err(error) = prune_replay_guards(pool, hid, BATCHES_PER_INGEST).await {
        tracing::warn!(%error, "DNS replay guards could not be pruned");
    }
}

/// Delete everything past the household's age and count limits, oldest first,
/// giving up the household lock between batches.
pub async fn enforce(pool: &PgPool, hid: Uuid, max_batches: usize) -> sqlx::Result<u64> {
    let mut conn = pool.acquire().await?;
    let cfg = DnsEventRetention::for_household(&mut conn, hid).await?;
    let cutoff = (cfg.cutoff(Utc::now()), 0);
    let bound = db::count_bound(&mut conn, hid, cfg.max_per_household)
        .await?
        .map_or(cutoff, |row| row.max(cutoff));
    drop(conn);
    let mut removed = 0;
    for _ in 0..max_batches {
        let mut tx = pool.begin().await?;
        let live: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
                .bind(hid)
                .fetch_optional(&mut *tx)
                .await?;
        // A limit changed while this runs starts its own pass with the new value.
        if live.is_none() || DnsEventRetention::for_household(&mut tx, hid).await? != cfg {
            break;
        }
        let batch = db::evict_batch(&mut tx, hid, bound, EVICT_BATCH).await?;
        tx.commit().await?;
        removed += batch;
        if (batch as i64) < EVICT_BATCH {
            break;
        }
    }
    if removed > 0 {
        STORED_COUNTS.lock().remove(&hid);
    }
    Ok(removed)
}

/// Rows a household keeps, exact for ordinary logs and briefly cached for large ones.
pub async fn stored_count(
    conn: &mut sqlx::PgConnection,
    hid: Uuid,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<i64> {
    if let Some((at, count)) = STORED_COUNTS.lock().get(&hid) {
        if at.elapsed() < COUNT_CACHE_FOR {
            return Ok(*count);
        }
    }
    let count = db::count_since(conn, hid, cutoff).await?;
    let mut counts = STORED_COUNTS.lock();
    counts.retain(|_, (at, _)| at.elapsed() < COUNT_CACHE_FOR);
    if count >= COUNT_CACHE_MIN {
        counts.insert(hid, (Instant::now(), count));
    }
    Ok(count)
}

/// Periodic age + count sweep used by `prune_auxiliary_retention` at startup and
/// on every retention tick, so idle households are pruned in production too.
pub async fn prune_dns_events(pool: &PgPool) -> anyhow::Result<u64> {
    let cfg = DnsEventRetention::from_env().clamped();
    let mut events = 0;
    for hid in db::households_with_events(pool).await? {
        events += enforce(pool, hid, usize::MAX).await?;
        prune_replay_guards(pool, hid, 1_000).await?;
    }
    let now = Utc::now();
    events += db::prune_all_events(pool, cfg.cutoff(now), cfg.max_per_household).await?;
    let batches =
        db::prune_all_batches(pool, cfg.cutoff(now), cfg.max_batches_per_household).await?;
    Ok(events.saturating_add(batches))
}

/// Like [`enforce`], gives up the household lock between batches.
async fn prune_replay_guards(pool: &PgPool, hid: Uuid, max_batches: usize) -> sqlx::Result<()> {
    for _ in 0..max_batches {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
            .bind(hid)
            .execute(&mut *tx)
            .await?;
        let removed =
            super::network_alert_db::prune_expired_admissions(&mut tx, hid, "dns", Utc::now())
                .await?;
        tx.commit().await?;
        if removed < super::network_alert_db::ADMISSION_PRUNE_BATCH {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_privacy_minimal_and_hard_capped() {
        let cfg = DnsEventRetention::default().clamped();
        assert_eq!(cfg.max_age_days, 7);
        assert_eq!(cfg.max_per_household, 1_000_000);
        assert_eq!(cfg.max_batches_per_household, 1_000);
        assert!(cfg.max_age_days <= HARD_MAX_AGE_DAYS);
        assert!(cfg.max_per_household <= HARD_MAX_PER_HOUSEHOLD);
        assert!(cfg.max_batches_per_household <= HARD_MAX_BATCHES_PER_HOUSEHOLD);
    }

    #[test]
    fn invalid_config_is_rejected_and_direct_config_is_clamped() {
        for bad in ["", "0", "-1", "nope", "31", "1.5"] {
            assert!(parse_max_age_days(bad).is_err(), "{bad}");
        }
        for bad in ["", "0", "-2", "nope", "2000001"] {
            assert!(parse_max_per_household(bad).is_err(), "{bad}");
        }
        let cfg = DnsEventRetention {
            max_age_days: 999,
            max_per_household: -5,
            max_batches_per_household: 99_999,
        }
        .clamped();
        assert_eq!(cfg.max_age_days, HARD_MAX_AGE_DAYS);
        assert_eq!(cfg.max_per_household, MIN_MAX_PER_HOUSEHOLD);
        assert_eq!(
            cfg.max_batches_per_household,
            HARD_MAX_BATCHES_PER_HOUSEHOLD
        );
        assert!(cfg.cutoff(Utc::now()) < Utc::now());
    }
}
