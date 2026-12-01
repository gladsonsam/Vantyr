//! Explicit gateway-local DNS lookup diagnostics. Never a general HTTP/network proxy.
use crate::DnsServer;
use hickory_server::proto::{
    op::{Message, MessageType, OpCode, Query},
    rr::{Name, RecordType},
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;
use vantyr_network_dns_settings::{
    DnsProbeRequest, DnsProbeResult, ProbeOutcome, ProbeRecordType, ProbeTarget,
};
pub async fn run(server: &DnsServer, request: &DnsProbeRequest) -> DnsProbeResult {
    let started = Instant::now();
    let before = server.status().bundle_generation;
    let mut result = DnsProbeResult {
        id: request.id,
        outcome: ProbeOutcome::Failed,
        response_code: None,
        answers: vec![],
        elapsed_ms: 0,
        bundle_generation: None,
        truncated: false,
    };
    let remaining = (request.expires_at - chrono::Utc::now())
        .to_std()
        .unwrap_or_default()
        .min(Duration::from_secs(5));
    if remaining.is_zero() || vantyr_network_dns_settings::hostname(&request.name).is_err() {
        return result;
    }
    let query = async {
        let mut target = server.bind_addr();
        if target.ip().is_unspecified() {
            target.set_ip(if target.is_ipv4() {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            } else {
                IpAddr::V6(Ipv6Addr::LOCALHOST)
            });
        }
        let bind = if target.is_ipv4() {
            "127.0.0.1:0"
        } else {
            "[::1]:0"
        };
        let socket = UdpSocket::bind(bind).await?;
        socket.connect(target).await?;
        let mut message = Message::new(
            u16::from_be_bytes([request.id.as_bytes()[0], request.id.as_bytes()[1]]),
            MessageType::Query,
            OpCode::Query,
        );
        message.metadata.recursion_desired = true;
        let kind = match request.record_type {
            ProbeRecordType::A => RecordType::A,
            ProbeRecordType::Aaaa => RecordType::AAAA,
            ProbeRecordType::Cname => RecordType::CNAME,
            ProbeRecordType::Txt => RecordType::TXT,
            ProbeRecordType::Mx => RecordType::MX,
            ProbeRecordType::Ns => RecordType::NS,
            ProbeRecordType::Https => RecordType::HTTPS,
        };
        let name = Name::from_ascii(format!("{}.", request.name))?;
        message.queries.push(Query::query(name.clone(), kind));
        if request.target == ProbeTarget::Upstream {
            let config = server.local_config();
            let target = if !config.upstreams.is_empty() {
                crate::config::RouteTarget::Plain {
                    upstreams: config.upstreams.clone(),
                }
            } else if !config.encrypted_upstreams.is_empty() {
                crate::config::RouteTarget::Encrypted {
                    upstreams: config.encrypted_upstreams.clone(),
                }
            } else {
                anyhow::bail!("No default upstreams configured");
            };
            let mut cache_config = config.cache.clone();
            cache_config.enabled = false;
            cache_config.use_hosts_file = false;
            let options =
                crate::runtime::resolver_options(&cache_config, &config.upstream_selection);
            let mut cache = crate::upstream::CacheControl::default();
            let handler = crate::runtime::build_forwarder(
                &target,
                options,
                None,
                &mut cache,
                crate::upstream_scope::QueryScope::Public
                    .with_subnet(config.cache.edns_client_subnet.as_deref())?,
            )?;
            let lower: hickory_server::proto::rr::LowerName = name.into();
            let lookup = handler
                .lookup(
                    &lower,
                    kind,
                    None,
                    hickory_server::zone_handler::LookupOptions::default(),
                )
                .await
                .map_result()
                .ok_or_else(|| anyhow::anyhow!("Upstream skipped diagnostic lookup"))?
                .map_err(|e| anyhow::anyhow!("Upstream diagnostic failed: {e}"))?;
            let mut response =
                Message::new(message.metadata.id, MessageType::Response, OpCode::Query);
            response.queries = message.queries;
            response.answers = lookup.iter().cloned().collect();
            return Ok::<_, anyhow::Error>(response);
        }
        socket.send(&message.to_vec()?).await?;
        let mut bytes = [0u8; 8192];
        let count = socket.recv(&mut bytes).await?;
        let response = Message::from_vec(&bytes[..count])?;
        anyhow::ensure!(
            response.metadata.id == message.metadata.id
                && response
                    .queries
                    .first()
                    .is_some_and(|q| q.name() == &name && q.query_type() == kind),
            "DNS diagnostic response mismatch"
        );
        Ok::<_, anyhow::Error>(response)
    };
    match tokio::time::timeout(remaining, query).await {
        Ok(Ok(response)) => {
            result.outcome = ProbeOutcome::Answered;
            result.response_code = Some(format!("{:?}", response.metadata.response_code));
            result.truncated = response.metadata.truncation || response.answers.len() > 16;
            result.answers = response
                .answers
                .iter()
                .take(16)
                .map(|record| {
                    let mut text = record
                        .to_string()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if text.len() > 512 {
                        let mut end = 512;
                        while !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        text.truncate(end);
                    }
                    text
                })
                .collect();
        }
        Err(_) => result.outcome = ProbeOutcome::TimedOut,
        _ => {}
    }
    result.elapsed_ms = started.elapsed().as_millis().min(10000) as u64;
    let after = server.status().bundle_generation;
    result.bundle_generation = (before == after).then_some(after);
    result
}
