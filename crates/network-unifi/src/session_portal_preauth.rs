//! Only the existing controller's bounded IPv4 pre-login slots are owned here.
//! Preserve configured ranges; add exact host routes, never a broad fallback.
use crate::Error;
use ipnet::Ipv4Net;
use serde_json::{Map, Value};
use std::{collections::BTreeSet, net::IpAddr};
fn invalid() -> Error {
    Error::Malformed("portal pre-login access")
}
fn key(i: usize) -> String {
    format!("allowed_subnet_{i}")
}
pub(super) fn fields(raw: &Value) -> Result<Value, Error> {
    let mut out = Map::new();
    for i in 1..=32 {
        let value = match raw.get(key(i)) {
            None => "",
            Some(v) => v.as_str().ok_or_else(invalid)?,
        };
        if !value.is_empty() {
            let _: Ipv4Net = value.parse().map_err(|_| invalid())?;
        }
        out.insert(key(i), Value::String(value.to_owned()));
    }
    Ok(Value::Object(out))
}
pub(super) fn valid(value: &Value) -> bool {
    value.as_object().is_some_and(|m| m.len() == 32) && fields(value).is_ok_and(|v| v == *value)
}
pub(super) fn covers(value: &Value, addresses: &[IpAddr]) -> bool {
    if addresses.is_empty() || addresses.len() > 32 || !valid(value) {
        return false;
    }
    let ranges: Vec<Ipv4Net> = (1..=32)
        .filter_map(|i| value.get(key(i)).and_then(Value::as_str)?.parse().ok())
        .collect();
    addresses.iter().all(|a| match a {
        IpAddr::V4(a) => {
            !a.is_unspecified()
                && !a.is_loopback()
                && !a.is_multicast()
                && !a.is_broadcast()
                && ranges.iter().any(|r| r.contains(a))
        }
        _ => false,
    })
}
pub(super) fn additions(before: &Value, addresses: &[IpAddr]) -> Result<Value, Error> {
    if addresses.is_empty() || addresses.len() > 32 || !valid(before) {
        return Err(invalid());
    }
    let mut after = before.clone();
    for a in addresses.iter().copied().collect::<BTreeSet<_>>() {
        let IpAddr::V4(a) = a else {
            return Err(Error::Unsupported("portal pre-login IPv6"));
        };
        if a.is_unspecified() || a.is_loopback() || a.is_multicast() || a.is_broadcast() {
            return Err(invalid());
        }
        if covers(&after, &[IpAddr::V4(a)]) {
            continue;
        }
        let empty = (1..=32)
            .find(|i| after[key(*i)] == "")
            .ok_or(Error::LimitExceeded("portal pre-login slots"))?;
        after[key(empty)] = Value::String(format!("{a}/32"));
    }
    Ok(after)
}
pub(super) fn only_additions(before: &Value, after: &Value) -> bool {
    valid(before)
        && valid(after)
        && (1..=32).all(|i| {
            let old = &before[key(i)];
            let new = &after[key(i)];
            old == new
                || (old == ""
                    && new
                        .as_str()
                        .and_then(|s| s.parse::<Ipv4Net>().ok())
                        .is_some_and(|n| {
                            n.prefix_len() == 32
                                && !n.addr().is_unspecified()
                                && !n.addr().is_loopback()
                                && !n.addr().is_multicast()
                                && !n.addr().is_broadcast()
                        }))
        })
}
