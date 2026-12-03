//! Server-timed, connection-scoped address observations. Never enrollment or policy identity.
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::net::IpAddr;
use uuid::Uuid;

pub(crate) const KEY: &str = "_server_network_evidence";

pub(crate) fn adapters(info: &Value) -> Vec<(String, String)> {
    let mut result = Vec::new();
    for adapter in info["adapters"].as_array().into_iter().flatten().take(128) {
        let Some(raw) = adapter["mac"].as_str() else {
            continue;
        };
        let mac: String = raw
            .chars()
            .filter(|c| !matches!(c, ':' | '-'))
            .collect::<String>()
            .to_ascii_lowercase();
        if mac.len() != 12
            || !mac.bytes().all(|c| c.is_ascii_hexdigit())
            || mac == "000000000000"
            || u8::from_str_radix(&mac[..2], 16).unwrap_or(1) & 1 != 0
        {
            continue;
        }
        for raw in adapter["ips"].as_array().into_iter().flatten().take(32) {
            let Some(ip) = raw.as_str().and_then(|s| s.parse::<IpAddr>().ok()) else {
                continue;
            };
            let ip = ip.to_canonical();
            let usable = match ip {
                IpAddr::V4(ip) => {
                    !ip.is_loopback()
                        && !ip.is_link_local()
                        && !ip.is_unspecified()
                        && !ip.is_multicast()
                        && !ip.is_broadcast()
                }
                IpAddr::V6(ip) => {
                    !ip.is_loopback()
                        && !ip.is_unspecified()
                        && !ip.is_multicast()
                        && !ip.is_unicast_link_local()
                }
            };
            if usable && result.len() < 64 {
                result.push((mac.clone(), ip.to_string()));
            }
        }
    }
    result.sort();
    result.dedup();
    result
}

pub(crate) fn observe(
    info: &Value,
    previous: Option<&Value>,
    connection: Uuid,
    now: DateTime<Utc>,
) -> Value {
    let old = previous.map(|p| &p[KEY]);
    let continuous = old.is_some_and(|p| {
        p["connection"].as_str() == Some(connection.to_string().as_str())
            && p["observed_at"]
                .as_str()
                .and_then(|s| s.parse::<DateTime<Utc>>().ok())
                .is_some_and(|t| t <= now && now.signed_duration_since(t).num_seconds() <= 660)
    });
    let addresses: Vec<Value> = adapters(info)
        .into_iter()
        .map(|(mac, address)| {
            let since = old
                .filter(|_| continuous)
                .and_then(|p| p["addresses"].as_array())
                .and_then(|rows| {
                    rows.iter()
                        .find(|r| r["mac"] == mac && r["address"] == address)
                })
                .and_then(|r| r["since"].as_str())
                .and_then(|s| s.parse::<DateTime<Utc>>().ok())
                .filter(|t| *t <= now)
                .unwrap_or(now);
            json!({"mac":mac,"address":address,"since":since})
        })
        .collect();
    json!({"connection":connection,"observed_at":now,"addresses":addresses})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn address_intervals_reset_on_change_reconnect_and_report_gap() {
        let now = Utc::now();
        let connection = Uuid::new_v4();
        let mut info = json!({"adapters":[{"mac":"2C-F0-5D-A8-AF-07","ips":["192.168.20.148","169.254.1.1","127.0.0.1","fe80::1","::1","::ffff:127.0.0.1"]}]});
        assert_eq!(
            adapters(&info),
            vec![("2cf05da8af07".into(), "192.168.20.148".into())]
        );
        info[KEY] = observe(&info, None, connection, now);
        let next = observe(
            &info,
            Some(&info),
            connection,
            now + chrono::Duration::seconds(300),
        );
        assert_eq!(
            next["addresses"][0]["since"],
            info[KEY]["addresses"][0]["since"]
        );
        for (conn, seconds) in [(Uuid::new_v4(), 300), (connection, 661)] {
            assert_ne!(
                observe(
                    &info,
                    Some(&info),
                    conn,
                    now + chrono::Duration::seconds(seconds)
                )["addresses"][0]["since"],
                info[KEY]["addresses"][0]["since"]
            );
        }
        let mut changed = info.clone();
        changed["adapters"][0]["ips"] = json!(["192.168.20.149"]);
        assert_ne!(
            observe(
                &changed,
                Some(&info),
                connection,
                now + chrono::Duration::seconds(300)
            )["addresses"][0]["since"],
            info[KEY]["addresses"][0]["since"]
        );
    }
}
