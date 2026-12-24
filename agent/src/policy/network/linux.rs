//! Linux network kill-switch: a dedicated nftables `inet` table that allows
//! loopback, established traffic, DNS/DHCP, and the Vantyr server endpoint.
//!
//! nftables requires `CAP_NET_ADMIN` (run the agent elevated); without privilege
//! `apply_block` returns an error and the capability block reports
//! `network_blocking: "needs_privilege"`.

use anyhow::Result;
use tracing::{debug, info};

/// Block all outbound internet traffic while keeping the Vantyr server reachable.
///
/// Resolves `server_hostname` to an IP (preferring IPv4) at call time and fails
/// if it cannot, since the nftables allow rule needs an address.
pub fn apply_block(server_hostname: &str, server_port: u16) -> Result<()> {
    let server_ip = resolve_server_ip(server_hostname, server_port)?;
    load_nft(&block_ruleset(server_ip, server_port))?;
    info!("Network block applied with nftables (server={server_ip}:{server_port}).");
    Ok(())
}

/// Restore outbound internet access by reversing `apply_block`.
pub fn remove_block() -> Result<()> {
    match load_nft(CLEAR) {
        Ok(()) => info!("Network block removed with nftables."),
        // Without nft or the rights to use it, no block can have been applied either.
        Err(e) => debug!("No network block to remove: {e}"),
    }
    Ok(())
}

/// Apply or lift the block directly.
pub(super) async fn apply_policy(
    blocked: bool,
    hostname: String,
    port: u16,
    _generation: Option<crate::permissions::Generation>,
) -> Result<()> {
    if blocked {
        super::run_blocking(move || super::apply_block(&hostname, port)).await
    } else {
        super::run_blocking(super::remove_block).await
    }
}

/// Load a ruleset. nft applies the whole script or none of it.
fn load_nft(ruleset: &str) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    // A write error means nft stopped early; its own message says why.
    let _ = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(ruleset.as_bytes()));
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("nft ({}): {}", output.status, stderr.trim());
    }
    Ok(())
}

fn resolve_server_ip(server_hostname: &str, server_port: u16) -> Result<std::net::IpAddr> {
    if let Ok(ip) = server_hostname.parse::<std::net::IpAddr>() {
        return Ok(ip);
    }

    use std::net::ToSocketAddrs;
    let addr_str = format!("{server_hostname}:{server_port}");
    let mut addrs: Vec<_> = addr_str
        .to_socket_addrs()
        .map_err(|e| anyhow::anyhow!("resolve Vantyr server hostname {server_hostname}: {e}"))?
        .collect();
    addrs.sort_by_key(|addr| if addr.ip().is_ipv4() { 0 } else { 1 });
    addrs
        .into_iter()
        .next()
        .map(|addr| addr.ip())
        .ok_or_else(|| anyhow::anyhow!("no addresses resolved for {server_hostname}"))
}

/// Removes our tables whether or not they exist: deleting a missing table is an error, so each is
/// added first. `vantyr_next` was left behind by agents up to 0.3.2.
const CLEAR: &str = "\
add table inet vantyr
delete table inet vantyr
add table inet vantyr_next
delete table inet vantyr_next
";

fn block_ruleset(server_ip: std::net::IpAddr, server_port: u16) -> String {
    let family = if server_ip.is_ipv4() { "ip" } else { "ip6" };
    format!(
        "{CLEAR}\
table inet vantyr {{
  chain output {{
    type filter hook output priority 0; policy drop;
    ct state established,related accept
    oif lo accept
    {family} daddr {server_ip} tcp dport {server_port} accept
    udp dport {{ 53, 67 }} accept
    tcp dport 53 accept
  }}
}}
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_replaces_our_tables_and_keeps_the_server_reachable() {
        let v4 = block_ruleset("192.0.2.1".parse().unwrap(), 443);
        assert!(v4.starts_with(CLEAR));
        assert!(v4.contains("ip daddr 192.0.2.1 tcp dport 443 accept"));
        let v6 = block_ruleset("2001:db8::1".parse().unwrap(), 9000);
        assert!(v6.contains("ip6 daddr 2001:db8::1 tcp dport 9000 accept"));
    }
}
