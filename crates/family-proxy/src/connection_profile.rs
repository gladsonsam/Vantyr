//! Secret-bearing connection settings for a maintained phone connection client.
//! This is configuration only: it does not install trust, start a VPN or claim
//! that any app's traffic is protected. Callers deliver it privately once.
use std::net::SocketAddr;

use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

/// sing-box HTTP CONNECT outbound, compatible with its 1.14 configuration.
/// No Debug implementation: serialization intentionally carries the credential.
#[derive(Clone, Serialize)]
pub struct HttpOutbound<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    tag: &'static str,
    server: String,
    server_port: u16,
    username: Uuid,
    password: &'a str,
    tls: ClientTls<'a>,
}

/// Optional verified home-network ranges from the selected router network.
/// An absent scope means an explicitly started home-only connection, not
/// automatic detection. Never infer these ranges from a server IP address.
pub struct HomeNetwork {
    ranges: Vec<String>,
    wifi_ssids: Vec<String>,
}
impl HomeNetwork {
    pub fn parse(ranges: &[String]) -> Result<Self> {
        if ranges.is_empty() || ranges.len() > 16 {
            bail!("Invalid home network scope");
        }
        let mut canonical = std::collections::BTreeSet::new();
        for range in ranges {
            if range.len() > 64 {
                bail!("Invalid home network scope");
            }
            let network: ipnet::IpNet = range
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid home network scope"))?;
            let private = match network {
                ipnet::IpNet::V4(net) => net.network().is_private() && net.broadcast().is_private(),
                ipnet::IpNet::V6(net) => {
                    net.network().is_unique_local() && net.broadcast().is_unique_local()
                }
            };
            if !private || !canonical.insert(network.trunc().to_string()) {
                bail!("Invalid home network scope");
            }
        }
        Ok(Self {
            ranges: canonical.into_iter().collect(),
            wifi_ssids: Vec::new(),
        })
    }
    /// Require the actual router-associated Wi-Fi names as well as its ranges.
    /// An address range alone is not a unique home-network identifier.
    pub fn for_wifi(ranges: &[String], names: &[String]) -> Result<Self> {
        let mut scope = Self::parse(ranges)?;
        if names.is_empty() || names.len() > 32 {
            bail!("Invalid home Wi-Fi scope");
        }
        let mut unique = std::collections::BTreeSet::new();
        for name in names {
            if name.is_empty()
                || name.len() > 32
                || name.chars().any(char::is_control)
                || !unique.insert(name.clone())
            {
                bail!("Invalid home Wi-Fi scope");
            }
        }
        scope.wifi_ssids = unique.into_iter().collect();
        Ok(scope)
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Outbound<'a> {
    Web(HttpOutbound<'a>),
    Direct {
        #[serde(rename = "type")]
        kind: &'static str,
        tag: &'static str,
    },
}

/// Maintained mobile-client TUN configuration. Only web TCP80/443 uses the
/// proxy; home DNS remains a distinct direct connection. Other protocols and
/// private LAN services are not claimed as inspected web traffic.
#[derive(Serialize)]
pub struct MobileProfile<'a> {
    log: Value,
    dns: Value,
    inbounds: Vec<Value>,
    outbounds: [Outbound<'a>; 2],
    route: Value,
}
impl<'a> MobileProfile<'a> {
    pub fn new(
        outbound: HttpOutbound<'a>,
        dns_server: SocketAddr,
        control_plane_host: &str,
        home: Option<&HomeNetwork>,
    ) -> Result<Self> {
        if dns_server.port() == 0
            || dns_server.ip().is_unspecified()
            || dns_server.ip().is_multicast()
        {
            bail!("Invalid home DNS endpoint");
        }
        let control_rule = match control_plane_host.parse::<std::net::IpAddr>() {
            Ok(ip) => {
                json!({"ip_cidr":[format!("{ip}/{}", if ip.is_ipv4() {32} else {128})],"action":"route","outbound":"direct"})
            }
            Err(_) => {
                json!({"domain":[crate::config::map_rule_host(control_plane_host)?],"action":"route","outbound":"direct"})
            }
        };
        let mut rules = vec![
            json!({"action":"sniff"}),
            json!({"protocol":"dns","action":"hijack-dns"}),
            control_rule,
            json!({"ip_is_private":true,"action":"route","outbound":"direct"}),
        ];
        let mut web =
            json!({"network":"tcp","port":[80,443],"action":"route","outbound":"vantyr-web"});
        let mut quic = json!({"network":"udp","port":443,"action":"reject"});
        let mut dns_rules = Vec::new();
        let dns_final = if let Some(home) = home {
            let scope = json!({"wifi":home.ranges});
            web["network_interface_address"] = scope.clone();
            quic["network_interface_address"] = scope.clone();
            let mut dns_rule =
                json!({"network_interface_address":scope,"action":"route","server":"home-dns"});
            if !home.wifi_ssids.is_empty() {
                for rule in [&mut web, &mut quic, &mut dns_rule] {
                    rule["network_type"] = json!("wifi");
                    rule["wifi_ssid"] = json!(home.wifi_ssids);
                }
            }
            dns_rules.push(dns_rule);
            "device-dns"
        } else {
            "home-dns"
        };
        let mut destinations = vec![
            dns_server.ip(),
            outbound.server.parse::<std::net::IpAddr>()?,
        ];
        if let Ok(ip) = control_plane_host.parse() {
            destinations.push(ip);
        }
        let tun = tun_addresses(home, &destinations)?;
        rules.extend([quic, web]);
        Ok(Self {
            log: json!({"level":"warn"}),
            dns: json!({"servers":[{"type":"tcp","tag":"home-dns","server":dns_server.ip().to_string(),"server_port":dns_server.port(),"detour":"direct"},
                {"type":"local","tag":"device-dns"}],"rules":dns_rules,"final":dns_final}),
            inbounds: vec![json!({"type":"tun","tag":"device","address":tun,
                "auto_route":true,"strict_route":true,"stack":"mixed"})],
            outbounds: [
                Outbound::Web(outbound),
                Outbound::Direct {
                    kind: "direct",
                    tag: "direct",
                },
            ],
            route: json!({"auto_detect_interface":true,"default_domain_resolver":"device-dns","rules":rules,"final":"direct"}),
        })
    }
}

fn tun_addresses(
    home: Option<&HomeNetwork>,
    destinations: &[std::net::IpAddr],
) -> Result<[String; 2]> {
    let networks: Vec<ipnet::IpNet> = home
        .map(|h| {
            h.ranges
                .iter()
                .map(|n| n.parse::<ipnet::IpNet>())
                .collect::<std::result::Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    let choose = |candidates: &[&str]| -> Result<String> {
        for value in candidates {
            let candidate: ipnet::IpNet = value.parse()?;
            if destinations.iter().any(|ip| candidate.contains(ip))
                || networks.iter().any(|net| {
                    net.contains(&candidate.network()) || candidate.contains(&net.network())
                })
            {
                continue;
            }
            return Ok((*value).into());
        }
        bail!("Home network overlaps the available connection addresses")
    };
    Ok([
        choose(&["172.19.0.1/30", "198.18.0.1/30", "198.19.0.1/30"])?,
        choose(&[
            "fdfe:dcba:9876::1/126",
            "fdfe:dcba:9877::1/126",
            "fd53:7661:6e74::1/126",
        ])?,
    ])
}

#[derive(Clone, Serialize)]
struct ClientTls<'a> {
    enabled: bool,
    insecure: bool,
    server_name: &'a str,
    alpn: [&'static str; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    certificate: Vec<&'a str>,
}

impl<'a> HttpOutbound<'a> {
    pub fn new(
        endpoint: SocketAddr,
        server_name: &'a str,
        public_ca_pem: Option<&'a str>,
        credential_id: Uuid,
        secret: &'a str,
    ) -> Result<Self> {
        if endpoint.port() == 0
            || endpoint.ip().is_unspecified()
            || endpoint.ip().is_multicast()
            || credential_id.is_nil()
            || !(16..=256).contains(&secret.len())
            || secret.bytes().any(|b| b.is_ascii_control())
        {
            bail!("Invalid private device connection settings");
        }
        if server_name.parse::<std::net::IpAddr>().is_err() {
            crate::config::map_rule_host(server_name)?;
        }
        if public_ca_pem.is_some_and(|pem| pem.is_empty() || pem.len() > 64 * 1024) {
            bail!("Invalid connection certificate");
        }
        Ok(Self {
            kind: "http",
            tag: "vantyr-web",
            server: endpoint.ip().to_string(),
            server_port: endpoint.port(),
            username: credential_id,
            password: secret,
            tls: ClientTls {
                enabled: true,
                insecure: false,
                server_name,
                alpn: ["http/1.1"],
                certificate: public_ca_pem.into_iter().collect(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phone_scope_applies_wifi_and_range_to_both_web_and_dns_and_avoids_tun_overlap() {
        let home = HomeNetwork::for_wifi(
            &["172.19.0.1/24".into(), "fdfe:dcba:9876::/64".into()],
            &["Family Wi-Fi".into()],
        )
        .unwrap();
        let outbound = HttpOutbound::new(
            "172.19.0.2:15354".parse().unwrap(),
            "172.19.0.2",
            None,
            Uuid::new_v4(),
            "owned-fake-credential",
        )
        .unwrap();
        let profile = MobileProfile::new(
            outbound,
            "172.19.0.2:53".parse().unwrap(),
            "app.example.test",
            Some(&home),
        )
        .unwrap();
        let value = serde_json::to_value(profile).unwrap();
        assert_eq!(
            value["inbounds"][0]["address"],
            json!(["198.18.0.1/30", "fdfe:dcba:9877::1/126"])
        );
        for rule in [
            &value["route"]["rules"][4],
            &value["route"]["rules"][5],
            &value["dns"]["rules"][0],
        ] {
            assert_eq!(rule["wifi_ssid"], json!(["Family Wi-Fi"]));
            assert_eq!(rule["network_type"], "wifi");
            assert_eq!(
                rule["network_interface_address"]["wifi"],
                json!(["172.19.0.0/24", "fdfe:dcba:9876::/64"])
            );
        }
        assert_eq!(value["dns"]["final"], "device-dns");
        assert_eq!(value["route"]["final"], "direct");
        // Opt-in check with the pinned maintained core. It creates no TUN,
        // network routes or trust changes; this is not phone acceptance.
        if let Some(executable) = std::env::var_os("VANTYR_TEST_SING_BOX") {
            let path =
                std::env::temp_dir().join(format!("vantyr-phone-scope-{}.json", Uuid::new_v4()));
            struct Guard(std::path::PathBuf);
            impl Drop for Guard {
                fn drop(&mut self) {
                    let _ = std::fs::remove_file(&self.0);
                }
            }
            let _guard = Guard(path.clone());
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            use std::io::Write;
            options
                .open(&path)
                .unwrap()
                .write_all(&serde_json::to_vec(&value).unwrap())
                .unwrap();
            let checked = std::process::Command::new(executable)
                .arg("check")
                .arg("-c")
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                checked.status.success(),
                "{}",
                String::from_utf8_lossy(&checked.stderr)
            );
        }
    }
    #[test]
    fn phone_scope_requires_explicit_valid_wifi_and_fails_when_all_tun_choices_conflict() {
        assert!(HomeNetwork::for_wifi(&["192.168.1.0/24".into()], &[]).is_err());
        assert!(
            HomeNetwork::for_wifi(&["192.168.1.0/24".into()], &["Home".into(), "Home".into()])
                .is_err()
        );
        let broad = HomeNetwork::for_wifi(&["fd00::/8".into()], &["Home".into()]).unwrap();
        assert!(tun_addresses(Some(&broad), &[]).is_err());
    }
}
