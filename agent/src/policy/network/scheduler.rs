//! Apply server/network blocking policy and run the internet curfew scheduler task.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::warn;

use crate::config::Config;

pub async fn apply_network_policy(
    blocked: bool,
    hostname: String,
    port: u16,
    generation: Option<crate::permissions::Generation>,
) {
    if blocked
        && !generation
            .is_some_and(|g| g.module == crate::permissions::Module::NetworkPolicy && g.valid())
    {
        return;
    }
    if let Err(e) = super::imp::apply_policy(blocked, hostname, port, generation).await {
        warn!("Could not change the network block (blocked={blocked}): {e:#}");
    }
}

/// Lifting the block while the grant is off. Each attempt starts several `netsh` / `nft`
/// processes, so it stops once there is nothing left to lift.
#[derive(Default)]
struct Lift {
    /// This grant-off period began with (or later turned out to have) a block in place.
    was_blocked: bool,
    /// Successful lifts so far. A change that was already running when the grant went can
    /// finish after the first, hence a second on the next tick.
    lifted: u8,
    done: bool,
}

impl Lift {
    fn attempted(&mut self, ok: bool) {
        self.lifted += u8::from(ok);
        // Without any sign of a block the attempt was only a precaution (and usually fails
        // for want of rights).
        self.done = !self.was_blocked || self.lifted >= 2;
    }
}

pub async fn run_internet_curfew_scheduler(shared_cfg: Arc<Mutex<Config>>) {
    use crate::policy::schedule as sched;

    let mut last_applied: Option<bool> = None;
    let mut lift = Lift::default();
    // Whether the last attempt to lift a block failed, so a persistent failure is logged
    // once instead of every tick.
    let mut lift_failed = false;
    let mut interval = tokio::time::interval(Duration::from_secs(20));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if !crate::permissions::allowed(crate::permissions::Module::NetworkPolicy) {
            if lift.done {
                continue;
            }
            // A revoked grant must not leave the machine cut off.
            lift.was_blocked |= last_applied == Some(true)
                || shared_cfg
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .internet_blocked;
            let result = if lift.was_blocked {
                super::imp::apply_policy(false, String::new(), 443, None).await
            } else {
                super::run_blocking(super::remove_block).await
            };
            lift.attempted(result.is_ok());
            match result {
                Ok(()) => {
                    lift_failed = false;
                    // A new grant has to put a block that still applies back in place.
                    last_applied = Some(false);
                }
                Err(e) => {
                    if !std::mem::replace(&mut lift_failed, true) {
                        warn!("Could not lift the network block without the grant: {e:#}");
                    }
                }
            }
            continue;
        }
        lift = Lift::default();

        let (hostname, port, desired, current, has_rules) = {
            let c = shared_cfg.lock().unwrap_or_else(|e| e.into_inner());
            let (h, p) = crate::policy::network::parse_server_host_port(&c.server_url)
                .unwrap_or_else(|| (String::new(), 443));
            let has_rules = !c.internet_block_rules.is_empty();
            let desired = if has_rules {
                c.internet_block_rules
                    .iter()
                    .any(|r| sched::is_active_now_local(&r.schedules))
            } else {
                c.internet_blocked
            };
            (h, p, desired, c.internet_blocked, has_rules)
        };

        let baseline = last_applied.unwrap_or(current);
        if desired == baseline {
            continue;
        }

        apply_network_policy(
            desired,
            hostname.clone(),
            port,
            crate::permissions::Generation::capture(crate::permissions::Module::NetworkPolicy),
        )
        .await;

        // Persist the applied state so we resume correctly after a reboot.
        if has_rules {
            if let Ok(mut c) = shared_cfg.lock() {
                c.internet_blocked = desired;
                if let Err(e) = crate::config::save_config_from_user_session(&c) {
                    warn!("Failed to save config (internet curfew scheduler): {e}");
                }
            }
        }
        last_applied = Some(desired);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lift_without_a_block_is_tried_once() {
        for ok in [true, false] {
            let mut lift = Lift::default();
            lift.attempted(ok);
            assert!(lift.done);
        }
    }

    #[test]
    fn a_block_is_lifted_until_it_worked_twice() {
        let mut lift = Lift {
            was_blocked: true,
            ..Lift::default()
        };
        for (ok, done) in [(false, false), (true, false), (false, false), (true, true)] {
            lift.attempted(ok);
            assert_eq!(lift.done, done);
        }
    }
}
