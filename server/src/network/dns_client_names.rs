//! Best-effort names for observed LAN clients, using the runtime's existing
//! NSS/local DNS configuration. Never on the DNS serving or ingest path.
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::{process::Command, sync::Semaphore};
use uuid::Uuid;

use super::dns_events_service::EventView;

type Cache = HashMap<(Uuid, IpAddr), (Instant, Option<String>)>;
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
static LOOKUPS: Semaphore = Semaphore::const_new(8);

fn local_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

fn hostname(output: &[u8], ip: IpAddr) -> Option<String> {
    let text = std::str::from_utf8(output).ok()?;
    let mut words = text.split_whitespace();
    if words.next()?.parse::<IpAddr>().ok()? != ip {
        return None;
    }
    let name = words.next()?.trim_end_matches('.');
    if name.is_empty()
        || name.len() > 253
        || name.parse::<IpAddr>().is_ok()
        || !name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
    {
        return None;
    }
    Some(name.to_owned())
}

async fn resolve(hid: Uuid, ip: IpAddr) -> Option<String> {
    if !local_address(ip) {
        return None;
    }
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((expires, name)) = cache.lock().ok()?.get(&(hid, ip)) {
        if *expires > Instant::now() {
            return name.clone();
        }
    }
    let _permit = LOOKUPS.try_acquire().ok()?;
    // No shell; the only argument is a parsed literal IP. Timeout kills/reaps
    // the child. Failures are negatively cached and leave the address visible.
    let output = tokio::time::timeout(
        Duration::from_millis(400),
        Command::new("getent")
            .args(["hosts", &ip.to_string()])
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let name = output
        .ok()
        .and_then(Result::ok)
        .filter(|result| result.status.success())
        .and_then(|result| hostname(&result.stdout, ip));
    if let Ok(mut entries) = cache.lock() {
        let now = Instant::now();
        entries.retain(|_, (expires, _)| *expires > now);
        if entries.len() < 1024 {
            let ttl = if name.is_some() { 300 } else { 60 };
            entries.insert((hid, ip), (now + Duration::from_secs(ttl), name.clone()));
        }
    }
    name
}

pub async fn enrich(hid: Uuid, rows: &mut [EventView]) {
    let mut addresses = Vec::new();
    for row in rows.iter() {
        if let Some(ip) = row
            .client_addr
            .as_deref()
            .and_then(|v| v.parse::<IpAddr>().ok())
        {
            if !addresses.contains(&ip) && addresses.len() < 8 {
                addresses.push(ip);
            }
        }
    }
    let results =
        futures_util::future::join_all(addresses.iter().map(|ip| resolve(hid, *ip))).await;
    let names: HashMap<_, _> = addresses.into_iter().zip(results).collect();
    for row in rows {
        row.client_hostname = row
            .client_addr
            .as_deref()
            .and_then(|v| v.parse::<IpAddr>().ok())
            .and_then(|ip| names.get(&ip).cloned().flatten());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_bounded_names_for_the_requested_local_address() {
        let ip = "192.168.1.10".parse().unwrap();
        assert_eq!(
            hostname(b"192.168.1.10 kitchen-speaker.home.arpa\n", ip).as_deref(),
            Some("kitchen-speaker.home.arpa")
        );
        assert!(hostname(b"192.168.1.11 other-device\n", ip).is_none());
        assert!(hostname(b"192.168.1.10 https://secret.invalid\n", ip).is_none());
        assert!(!local_address("8.8.8.8".parse().unwrap()));
    }
}
