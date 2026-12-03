//! Read-only UniFi observations. No traffic decryption or person inference.
use crate::{session::SessionClient, Error};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
#[derive(Clone, Serialize, Deserialize)]
pub struct Application {
    pub application_id: u32,
    pub category_id: u32,
    pub name: Option<String>,
    pub category_name: Option<String>,
    pub received_bytes: u64,
    pub transmitted_bytes: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Client {
    pub id: String,
    pub canonical_key: String,
    pub label: String,
    pub address: Option<String>,
    pub network_id: Option<String>,
    pub wired: Option<bool>,
    pub last_seen: Option<i64>,
    pub applications: Vec<Application>,
}
#[derive(Serialize, Deserialize)]
pub struct Visibility {
    pub clients: Vec<Client>,
    pub applications: Vec<Application>,
    pub traffic_status: String,
    pub window_start: i64,
    pub window_end: i64,
}
fn malformed() -> Error {
    Error::Malformed("network visibility")
}
fn number(v: &Value, key: &str) -> Result<u64, Error> {
    v.get(key)
        .and_then(Value::as_u64)
        .filter(|v| *v <= 9_007_199_254_740_991)
        .ok_or_else(malformed)
}
pub(crate) fn canonical(s: &str) -> Option<String> {
    let parts: Vec<_> = s.split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = parts
        .iter()
        .map(|p| u8::from_str_radix(p, 16).ok())
        .collect();
    let b = bytes?;
    if b[0] & 1 != 0 || b.iter().all(|b| *b == 0) {
        return None;
    }
    Some(b.iter().map(|b| format!("{b:02x}")).collect())
}
fn apps(v: &Value, catalog: &Value) -> Result<Vec<Application>, Error> {
    let rows = v.as_array().ok_or_else(malformed)?;
    if rows.len() > 512 {
        return Err(Error::LimitExceeded("visibility applications"));
    }
    let mut seen = std::collections::BTreeSet::new();
    rows.iter()
        .map(|r| {
            let app = u32::try_from(number(r, "application")?).map_err(|_| malformed())?;
            let cat = u32::try_from(number(r, "category")?).map_err(|_| malformed())?;
            if app > 65535 || cat > 255 || !seen.insert((cat, app)) {
                return Err(malformed());
            }
            let id = ((cat as u64) << 16) | app as u64;
            Ok(Application {
                application_id: app,
                category_id: cat,
                category_name: catalog["categories"]
                    .get(cat.to_string())
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                name: catalog["applications"]
                    .get(id.to_string())
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                received_bytes: number(r, "bytes_received")?,
                transmitted_bytes: number(r, "bytes_transmitted")?,
            })
        })
        .collect()
}
impl SessionClient {
    pub async fn network_visibility(&self, site: &str) -> Result<Visibility, Error> {
        self.selected(site)?;
        let rows = self.collection(&format!("s/{site}/stat/sta")).await?;
        let mut seen = std::collections::BTreeSet::new();
        let mut clients = Vec::new();
        for r in rows {
            let Some(key) = r.get("mac").and_then(Value::as_str).and_then(canonical) else {
                continue;
            };
            if !seen.insert(key.clone()) {
                return Err(malformed());
            }
            let id = r.get("_id").and_then(Value::as_str).ok_or_else(malformed)?;
            crate::config::validate_resource_id(id)?;
            clients.push(Client {
                id: id.into(),
                canonical_key: key,
                label: r
                    .get("name")
                    .or_else(|| r.get("hostname"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unnamed device")
                    .chars()
                    .take(128)
                    .collect(),
                address: r
                    .get("ip")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<std::net::IpAddr>().ok())
                    .map(|a| a.to_string()),
                network_id: r
                    .get("network_id")
                    .and_then(Value::as_str)
                    .filter(|s| crate::config::validate_resource_id(s).is_ok())
                    .map(str::to_owned),
                wired: r.get("is_wired").and_then(Value::as_bool),
                last_seen: r.get("last_seen").and_then(Value::as_i64),
                applications: vec![],
            });
        }
        let end = chrono::Utc::now().timestamp_millis();
        let start = end - 86_400_000;
        let mut out = Visibility {
            clients,
            applications: vec![],
            traffic_status: "unavailable".into(),
            window_start: start,
            window_end: end,
        };
        match self.visibility_traffic(site, start, end).await {
            Ok(data) => {
                let names: Value = serde_json::from_str(include_str!("dpi-applications.json"))
                    .map_err(|_| malformed())?;
                out.applications = apps(&data["total_usage_by_app"], &names)?;
                let rows = data["client_usage_by_app"]
                    .as_array()
                    .ok_or_else(malformed)?;
                if rows.len() > 400 {
                    return Err(Error::LimitExceeded("visibility clients"));
                }
                let mut by_mac = BTreeMap::new();
                for r in rows {
                    let key = r["client"]["mac"]
                        .as_str()
                        .and_then(canonical)
                        .ok_or_else(malformed)?;
                    if by_mac
                        .insert(key, apps(&r["usage_by_app"], &names)?)
                        .is_some()
                    {
                        return Err(malformed());
                    }
                }
                for c in &mut out.clients {
                    c.applications = by_mac.remove(&c.canonical_key).unwrap_or_default();
                }
                out.traffic_status = if out.applications.is_empty() {
                    "no_data"
                } else {
                    "available"
                }
                .into();
            }
            Err(Error::Missing | Error::Unsupported(_)) => {
                out.traffic_status = "unsupported".into()
            }
            Err(Error::AuthDenied) => out.traffic_status = "access_denied".into(),
            Err(_) => {}
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_bounds() {
        let n: Value = serde_json::from_str(include_str!("dpi-applications.json")).unwrap();
        let v = serde_json::json!([{"application":185,"category":20,"bytes_received":10,"bytes_transmitted":4}]);
        assert_eq!(apps(&v, &n).unwrap()[0].name.as_deref(), Some("SSL/TLS"));
        let mut bad = v.clone();
        bad[0]["bytes_received"] = serde_json::json!(-1);
        assert!(apps(&bad, &n).is_err());
        bad = v.clone();
        bad.as_array_mut().unwrap().push(v[0].clone());
        assert!(apps(&bad, &n).is_err());
        assert!(canonical("01:00:00:00:00:00").is_none());
        assert_eq!(
            canonical("AA:BB:CC:11:22:33").as_deref(),
            Some("aabbcc112233")
        );
    }
}
