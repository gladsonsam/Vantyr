//! Operator-local, bounded source admission.
//!
//! One handler-owned gate is shared by every DNS listener. A subnet key comes
//! only from the accepted socket IP (never from device identity or a proxy
//! header) and holds one maintained `ratelimit` token bucket. The map is
//! hard-capped; at the cap new subnets fail closed. Idle cells are reclaimed
//! only opportunistically on a new-key insertion, and only after the cell has
//! been idle at least `max(idle_secs, ceil(burst/qps) + 1)` seconds, so recycling
//! a key can never hand out a burst the maintained limiter had not yet earned.
//!
//! No token algorithm is implemented here: `Builder`/`Ratelimiter` are the
//! maintained ratelimit 2.0.0 components and the only consumption path is
//! `try_wait()`. Production uses an explicit `StdClock`; all bucket states and
//! idle timestamps share one clock origin through a small `Arc` wrapper.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hickory_server::proto::rr::RecordType;
use ipnet::IpNet;
use ratelimit::{Builder, Clock, Ratelimiter, StdClock};

use crate::config::{normalize_ip, parsed_range, AdmissionConfig};

/// One clock origin shared by every bucket and by idle bookkeeping.
struct SharedClock<C>(Arc<C>);

impl<C> Clone for SharedClock<C> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<C: Clock> Clock for SharedClock<C> {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

struct Slot<C: Clock> {
    limiter: Ratelimiter<SharedClock<C>>,
    last_seen: Duration,
}

/// Why a query was refused before it could be answered. Each value maps to a
/// bounded, safe observation token; nothing here claims a policy decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AdmissionDenial {
    Limited,
    Full,
    AnyGuard,
}

impl AdmissionDenial {
    pub(crate) fn event_code(self) -> &'static str {
        match self {
            Self::Limited => "admission_limited",
            Self::Full => "admission_full",
            Self::AnyGuard => "admission_any_guard",
        }
    }
}

pub(crate) struct Admission<C: Clock = StdClock> {
    slots: Mutex<HashMap<IpNet, Slot<C>>>,
    clock: SharedClock<C>,
    rate: u64,
    burst: u64,
    max_keys: usize,
    prefix_v4: u8,
    prefix_v6: u8,
    /// max(config idle, ceil(burst/qps) + 1s). Period is the fixed 1 s default
    /// and both inputs are validated to 1..=10_000, giving a conservative bound.
    idle: Duration,
    whitelist: Vec<IpNet>,
    any_guard: bool,
    enabled: bool,
}

impl Admission<StdClock> {
    /// Production construction with an explicit standard monotonic clock.
    pub(crate) fn new(config: &AdmissionConfig) -> Self {
        Self::with_clock(config, StdClock::default())
    }
}

impl<C: Clock + Send + Sync> Admission<C> {
    pub(crate) fn with_clock(config: &AdmissionConfig, clock: C) -> Self {
        let rate = u64::from(config.queries_per_second);
        let burst = u64::from(config.burst);
        // Validated bounds make qps non-zero and the sum far below u64::MAX.
        let refill_secs = burst.div_ceil(rate);
        let idle = Duration::from_secs(config.idle_secs.max(refill_secs + 1));
        let whitelist = config
            .whitelist
            .iter()
            .map(|raw| parsed_range(raw).expect("admission whitelist validated"))
            .collect();
        Self {
            slots: Mutex::new(HashMap::new()),
            clock: SharedClock(Arc::new(clock)),
            rate,
            burst,
            max_keys: config.max_keys,
            prefix_v4: config.prefix_v4,
            prefix_v6: config.prefix_v6,
            idle,
            whitelist,
            any_guard: config.any_guard,
            enabled: config.enabled,
        }
    }

    fn limiter(&self) -> Option<Ratelimiter<SharedClock<C>>> {
        // Validated inputs make this infallible; a defensive `None` still
        // fails closed rather than panicking on the query path.
        Builder::with_clock(self.rate, self.clock.clone())
            .max_tokens(self.burst)
            // Startup burst matches the operator's configured allowance.
            .initial_available(self.burst)
            .build()
            .ok()
    }

    fn whitelisted(&self, source: IpAddr) -> bool {
        let source = normalize_ip(source);
        self.whitelist.iter().any(|range| range.contains(&source))
    }

    /// Group the raw socket IP into one bucket. This is deliberately separate
    /// from `Config::device_for`: it grants no identity and changes no policy.
    fn subnet_key(&self, source: IpAddr) -> IpNet {
        let source = normalize_ip(source);
        let prefix = match source {
            IpAddr::V4(_) => self.prefix_v4,
            IpAddr::V6(_) => self.prefix_v6,
        };
        IpNet::new(source, prefix)
            .expect("admission prefix validated")
            .trunc()
    }

    /// QPS/burst admission. Returns `None` when the query may proceed to the
    /// normal policy path. The map lock is held across the synchronous
    /// `try_wait()` (no await), so no other task can sweep or insert a second
    /// bucket for the same subnet while a decision is in flight.
    pub(crate) fn check(&self, source: IpAddr) -> Option<AdmissionDenial> {
        if !self.enabled || self.whitelisted(source) {
            return None;
        }
        let key = self.subnet_key(source);
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(slot) = slots.get_mut(&key) {
            let allowed = slot.limiter.try_wait().is_ok();
            slot.last_seen = self.clock.elapsed();
            return if allowed {
                None
            } else {
                Some(AdmissionDenial::Limited)
            };
        }

        if slots.len() >= self.max_keys {
            let now = self.clock.elapsed();
            // Idle reclamation is the only way a new subnet can enter a full
            // map. The lifetime bound above prevents an early quota renewal.
            slots.retain(|_, slot| now.saturating_sub(slot.last_seen) < self.idle);
            if slots.len() >= self.max_keys {
                return Some(AdmissionDenial::Full);
            }
        }

        let Some(limiter) = self.limiter() else {
            return Some(AdmissionDenial::Full);
        };
        let allowed = limiter.try_wait().is_ok();
        slots.insert(
            key,
            Slot {
                limiter,
                last_seen: self.clock.elapsed(),
            },
        );
        if allowed {
            None
        } else {
            Some(AdmissionDenial::Limited)
        }
    }

    /// Independent ANY guard. Deliberately not gated on `enabled`: an operator
    /// may stop amplification without turning on QPS admission. A whitelist
    /// CIDR bypasses this admission gate only, never household policy.
    pub(crate) fn any_guard(&self, source: IpAddr, qtype: RecordType) -> bool {
        self.any_guard && qtype == RecordType::ANY && !self.whitelisted(source)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

#[cfg(test)]
pub(crate) use tests::FakeClock;

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Clone)]
    pub(crate) struct FakeClock(pub(crate) Arc<AtomicU64>);

    impl Clock for FakeClock {
        fn elapsed(&self) -> Duration {
            Duration::from_nanos(self.0.load(Ordering::SeqCst))
        }
    }

    fn v4(last: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, last))
    }

    fn mapped(last: u8) -> IpAddr {
        IpAddr::V6(std::net::Ipv6Addr::new(
            0,
            0,
            0,
            0,
            0,
            0xffff,
            0x7f00,
            u16::from(last),
        ))
    }

    fn base() -> AdmissionConfig {
        AdmissionConfig {
            enabled: true,
            prefix_v4: 32,
            ..AdmissionConfig::default()
        }
    }

    #[test]
    fn idle_cannot_renew_a_bucket_before_full_refill() {
        let mut config = base();
        config.queries_per_second = 1;
        config.burst = 10_000; // full refill is 10_000 s, not 1_000 s
        config.max_keys = 1;
        config.idle_secs = 1;
        let clock = FakeClock(Arc::new(AtomicU64::new(0)));
        let admission = Admission::with_clock(&config, clock.clone());
        assert_eq!(admission.idle, Duration::from_secs(10_001));

        let source = v4(2);
        // The bucket starts with the whole configured burst and drains to zero.
        for _ in 0..10_000 {
            assert_eq!(admission.check(source), None);
        }
        assert_eq!(admission.check(source), Some(AdmissionDenial::Limited));

        // Two seconds of idle must NOT evict the cell into a fresh burst: a
        // new subnet still fails closed at the one-key cap.
        clock
            .0
            .store(Duration::from_secs(2).as_nanos() as u64, Ordering::SeqCst);
        assert_eq!(admission.check(v4(3)), Some(AdmissionDenial::Full));
        assert_eq!(admission.len(), 1);
        // Only after a whole refill plus the margin may the cell be reclaimed.
        clock.0.store(
            Duration::from_secs(10_002).as_nanos() as u64,
            Ordering::SeqCst,
        );
        assert_eq!(admission.check(v4(3)), None);
        assert_eq!(admission.len(), 1);
    }

    #[test]
    fn refill_uses_elapsed_monotonic_time_after_a_late_bucket_creation() {
        let mut config = base();
        config.queries_per_second = 2;
        config.burst = 1;
        let clock = FakeClock(Arc::new(AtomicU64::new(100_000_000_000)));
        let admission = Admission::with_clock(&config, clock.clone());
        assert_eq!(admission.check(v4(2)), None);
        assert_eq!(admission.check(v4(2)), Some(AdmissionDenial::Limited));
        clock.0.fetch_add(499_000_000, Ordering::SeqCst);
        assert_eq!(admission.check(v4(2)), Some(AdmissionDenial::Limited));
        clock.0.fetch_add(1_000_000, Ordering::SeqCst);
        assert_eq!(admission.check(v4(2)), None);
        assert_eq!(admission.check(v4(2)), Some(AdmissionDenial::Limited));
    }

    #[test]
    fn full_map_fails_closed_then_reclaims_idle_cell() {
        let mut config = base();
        config.queries_per_second = 1;
        config.burst = 1;
        config.max_keys = 1;
        config.idle_secs = 1;
        let clock = FakeClock(Arc::new(AtomicU64::new(0)));
        let admission = Admission::with_clock(&config, clock.clone());

        assert_eq!(admission.check(v4(2)), None);
        assert_eq!(admission.check(v4(3)), Some(AdmissionDenial::Full));
        assert_eq!(admission.len(), 1);
        // Effective idle is max(1s, 1s + 1s) = 2s.
        clock
            .0
            .store(Duration::from_secs(3).as_nanos() as u64, Ordering::SeqCst);
        assert_eq!(admission.check(v4(3)), None);
        assert_eq!(admission.len(), 1);
    }

    #[test]
    fn mapped_ip_shares_bucket_and_whitelist_bypasses_only_admission() {
        let mut config = base();
        config.queries_per_second = 1;
        config.burst = 1;
        config.prefix_v4 = 32;
        config.any_guard = true;
        config.whitelist = vec!["127.0.0.9/32".to_owned()];
        let clock = FakeClock(Arc::new(AtomicU64::new(0)));
        let admission = Admission::with_clock(&config, clock);

        assert_eq!(admission.check(v4(2)), None);
        // IPv4-mapped IPv6 folds to the same subnet as the v4 literal.
        assert_eq!(admission.check(mapped(2)), Some(AdmissionDenial::Limited));
        // Whitelisted sources skip admission, but `any_guard` is a separate
        // gate and is bypassed only for that same operator CIDR.
        assert_eq!(admission.check(v4(9)), None);
        assert_eq!(admission.check(mapped(9)), None);
        assert!(admission.any_guard(v4(2), RecordType::ANY));
        assert!(!admission.any_guard(v4(2), RecordType::A));
        assert!(!admission.any_guard(v4(9), RecordType::ANY));
    }

    #[test]
    fn concurrent_checks_share_one_bucket_without_splitting_the_burst() {
        let mut config = base();
        config.burst = 10;
        let admission = Arc::new(Admission::with_clock(
            &config,
            FakeClock(Arc::new(AtomicU64::new(0))),
        ));
        let barrier = Arc::new(std::sync::Barrier::new(32));
        let handles: Vec<_> = (0..32)
            .map(|_| {
                let admission = admission.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    admission.check(v4(2)).is_none()
                })
            })
            .collect();
        let admitted = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .filter(|allowed| *allowed)
            .count();
        assert_eq!(admitted, 10);
        assert_eq!(admission.len(), 1);
    }

    #[test]
    fn any_guard_is_independent_of_qps() {
        let config = AdmissionConfig {
            enabled: false, // QPS off
            any_guard: true,
            ..AdmissionConfig::default()
        };
        let admission = Admission::with_clock(&config, FakeClock(Arc::new(AtomicU64::new(0))));
        assert_eq!(admission.check(v4(2)), None);
        assert!(admission.any_guard(v4(2), RecordType::ANY));
    }
}
