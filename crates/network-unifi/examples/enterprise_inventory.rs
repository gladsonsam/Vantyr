//! Operator diagnostic: private configuration on stdin, safe selected metadata
//! on stdout. No controller writes or system trust changes.
use serde::Deserialize;
use std::io::{self, Read};
use vantyr_network_unifi::session::{SessionClient, SessionConfig};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    base: String,
    username: String,
    password: String,
    site: String,
    ca: String,
    connect_ip: std::net::IpAddr,
    network: String,
    wifi: String,
    #[serde(default)]
    service_flows: Vec<vantyr_network_unifi::session_firewall::ServiceFlow>,
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    io::stdin().take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err("Private configuration exceeds its limit".into());
    }
    let cfg: Input =
        serde_json::from_slice(&bytes).map_err(|_| "Private configuration is invalid")?;
    bytes.fill(0);
    let client = SessionClient::new(
        SessionConfig::new(
            &cfg.base,
            cfg.username,
            cfg.password,
            vec![cfg.site.clone()],
            true,
        )?
        .with_trusted_ca_pem(cfg.ca)
        .with_connect_ip(cfg.connect_ip)?,
    )?;
    let result = async {
        if !cfg.service_flows.is_empty() {
            let inventory = client.firewall_inventory(&cfg.site).await?;
            return Ok(serde_json::json!({"assessments":inventory.assess(&cfg.network,&cfg.service_flows)?}));
        }
        let inventory = client.enterprise_inventory(&cfg.site).await?;
        let candidate=inventory.candidate(&cfg.network, &cfg.wifi)?;
        Ok::<_,vantyr_network_unifi::Error>(serde_json::json!({"wifi":candidate,"security_options":inventory.security_options(&cfg.wifi)?}))
    }
    .await;
    let _ = client.logout().await;
    println!("{}", serde_json::to_string(&result?)?);
    Ok(())
}
