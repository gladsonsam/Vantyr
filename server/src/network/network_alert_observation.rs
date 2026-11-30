//! Projection of the EXACT persisted representation. The accepted matcher is
//! source-specific: observation canonical bytes must already be persisted;
//! RULE validation remains independently strict. No source data is reconstructed.
use super::network_alert_dto::{self as dto, HttpVisibility, RetainedObservation, RetainedPath};

pub(super) fn dns(host: &str) -> Option<RetainedObservation> {
    super::network_alert_match::validate_observed_dns_host(host).ok()?;
    Some(RetainedObservation::Dns {
        host: host.to_owned(),
    })
}
pub(super) fn proxy(origin: &str, path: &str, visibility: &str) -> Option<RetainedObservation> {
    let parsed = url::Url::parse(origin).ok()?;
    let host = parsed.host_str()?;
    super::network_alert_match::validate_observed_proxy_origin(origin, host).ok()?;
    let visibility = match visibility {
        "plain_http" => HttpVisibility::PlainHttp,
        "inspected_https" => HttpVisibility::InspectedHttps,
        "connect" => HttpVisibility::Connect,
        _ => return None,
    };
    if (visibility == HttpVisibility::PlainHttp && parsed.scheme() != "http")
        || (visibility == HttpVisibility::InspectedHttps && parsed.scheme() != "https")
        || (visibility == HttpVisibility::Connect
            && (parsed.scheme() != "connect" || !path.is_empty()))
    {
        return None;
    }
    let path = if visibility != HttpVisibility::Connect
        && dto::validate_path(path).is_ok()
        && super::proxy_events_dto::normalize_path(path).is_ok()
    {
        RetainedPath::Available(path.to_owned())
    } else {
        RetainedPath::Unavailable
    };
    Some(RetainedObservation::Http {
        visibility,
        host: host.to_owned(),
        origin: origin.to_owned(),
        path,
    })
}
pub(super) fn host_url(observation: &RetainedObservation) -> (&str, Option<String>) {
    match observation {
        RetainedObservation::Dns { host } => (host, None),
        RetainedObservation::Http {
            host, origin, path, ..
        } => (
            host,
            match path {
                RetainedPath::Available(path) => Some(format!("{origin}{path}")),
                _ => None,
            },
        ),
    }
}
