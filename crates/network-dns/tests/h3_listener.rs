//! Maintained HTTP/3 listener with real QUIC, generated trust and policy decisions.
mod support;
use futures_util::StreamExt;
use hickory_resolver::net::{h3::H3ClientStream, xfer::DnsRequestSender};
use hickory_resolver::proto::{
    op::{DnsRequest, DnsRequestOptions, Message, MessageType, OpCode, Query, ResponseCode},
    rr::{Name, RecordType},
};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use serde_json::json;
use std::{fs, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use vantyr_network_dns::endpoint::Transport;
use vantyr_network_dns::{Config, DnsServer};

struct Fixture {
    dir: PathBuf,
    ca: String,
    config: serde_json::Value,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
fn fixture() -> Fixture {
    let mut ca = CertificateParams::new(vec!["local h3 test ca".into()]).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let leaf = CertificateParams::new(vec!["dns.example.test".into(), "alias.example.test".into()])
        .unwrap();
    let key = KeyPair::generate().unwrap();
    let cert = leaf
        .signed_by(&key, &Issuer::from_params(&ca, &ca_key))
        .unwrap();
    let dir = std::env::temp_dir().join(format!("vantyr-h3-listener-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    fs::write(&cert_path, cert.pem()).unwrap();
    fs::write(&key_path, key.serialize_pem()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let config = json!({"household_id":support::HOUSEHOLD,"policy_revision":1,"bind":{"address":"127.0.0.1","port":0},"profiles":{"adult":[{"effect":"deny","match":{"type":"exact","value":"blocked.h3.test"}},{"effect":"allow","match":{"type":"suffix","value":"h3.test"}}],"restricted":[]},"default_device_profile":"restricted","devices":[{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","source_ips":["127.0.0.1"]}],"local_zones":{"h3.test.":[{"type":"a","name":"allowed.h3.test.","addr":"192.0.2.55","ttl":60},{"type":"a","name":"blocked.h3.test.","addr":"192.0.2.56","ttl":60}]},"h3_listener":{"enabled":true,"bind":{"address":"127.0.0.1","port":0},"hostname":"dns.example.test","path":"/dns-query","cert_path":cert_path,"key_path":key_path}});
    Fixture {
        dir,
        ca: ca_cert.pem(),
        config,
    }
}
async fn query(
    address: SocketAddr,
    ca: &str,
    hostname: &str,
    name: &str,
) -> Result<Message, String> {
    let mut roots = rustls::RootCertStore::empty();
    for block in pem::parse_many(ca).map_err(|e| e.to_string())? {
        roots
            .add(rustls::pki_types::CertificateDer::from(
                block.contents().to_vec(),
            ))
            .map_err(|e| e.to_string())?;
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.enable_early_data = false;
    let mut stream = H3ClientStream::builder()
        .crypto_config(config)
        .request_timeout(Duration::from_secs(3))
        .build(address, Arc::from(hostname), Arc::from("/dns-query"))
        .await
        .map_err(|e| e.to_string())?;
    let mut message = Message::new(91, MessageType::Query, OpCode::Query);
    message.metadata.recursion_desired = true;
    message.metadata.checking_disabled = true;
    message.add_query(Query::query(Name::from_ascii(name).unwrap(), RecordType::A));
    let mut response = stream.send_message(DnsRequest::new(message, DnsRequestOptions::default()));
    let message = tokio::time::timeout(Duration::from_secs(4), response.next())
        .await
        .map_err(|_| "HTTP/3 query timed out".to_owned())?
        .ok_or_else(|| "No HTTP/3 response".to_owned())?
        .map_err(|e| e.to_string())?
        .into_message();
    stream.shutdown();
    Ok(message)
}
#[tokio::test]
async fn h3_uses_verified_tls_and_the_same_household_policy_and_releases_its_socket() {
    let f = fixture();
    let server = DnsServer::start(Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap())
        .await
        .unwrap();
    let endpoint = server
        .actual_endpoints()
        .into_iter()
        .find(|e| e.transport == Transport::H3)
        .unwrap();
    assert_eq!(endpoint.server_name.as_deref(), Some("dns.example.test"));
    assert_eq!(endpoint.path.as_deref(), Some("/dns-query"));
    let answer = query(
        endpoint.local_addr,
        &f.ca,
        "dns.example.test",
        "allowed.h3.test.",
    )
    .await
    .unwrap();
    assert_eq!(
        support::addresses(&answer),
        vec!["192.0.2.55".parse::<std::net::IpAddr>().unwrap()]
    );
    support::assert_flags(&answer);
    let blocked = query(
        endpoint.local_addr,
        &f.ca,
        "dns.example.test",
        "blocked.h3.test.",
    )
    .await
    .unwrap();
    assert_eq!(blocked.response_code, ResponseCode::NXDomain);
    assert!(blocked.answers.is_empty());
    assert!(query(
        endpoint.local_addr,
        &f.ca,
        "wrong.example.test",
        "allowed.h3.test."
    )
    .await
    .is_err());
    let other = fixture();
    assert!(query(
        endpoint.local_addr,
        &other.ca,
        "dns.example.test",
        "allowed.h3.test."
    )
    .await
    .is_err());
    // Both names appear in the certificate; the listener requires its configured TLS SNI.
    assert!(query(
        endpoint.local_addr,
        &f.ca,
        "alias.example.test",
        "allowed.h3.test."
    )
    .await
    .is_err());
    server.stop_and_wait(Duration::from_secs(5)).await.unwrap();
    let _socket = tokio::net::UdpSocket::bind(endpoint.local_addr)
        .await
        .unwrap();
}
#[test]
fn h3_rejects_unsupported_paths_and_retains_omission_compatibility() {
    let mut f = fixture();
    f.config["h3_listener"]["path"] = json!("/custom-path");
    assert!(Config::parse(&serde_json::to_vec(&f.config).unwrap()).is_err());
    f.config.as_object_mut().unwrap().remove("h3_listener");
    let config = Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap();
    assert!(serde_json::to_value(config)
        .unwrap()
        .get("h3_listener")
        .is_none());
}

fn client_config(ca: &str) -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    for block in pem::parse_many(ca).unwrap() {
        roots
            .add(rustls::pki_types::CertificateDer::from(
                block.contents().to_vec(),
            ))
            .unwrap();
    }
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"h3".to_vec()];
    config.enable_early_data = false;
    config
}

async fn raw_request(
    address: SocketAddr,
    ca: &str,
    request: http::Request<()>,
    body: Vec<u8>,
) -> (http::StatusCode, Vec<u8>) {
    use bytes::{Buf, Bytes};
    let config = quinn::crypto::rustls::QuicClientConfig::try_from(client_config(ca)).unwrap();
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(config)));
    let connection = endpoint
        .connect(address, "dns.example.test")
        .unwrap()
        .await
        .unwrap();
    let (mut driver, mut client) = h3::client::new(h3_quinn::Connection::new(connection))
        .await
        .unwrap();
    let task = tokio::spawn(async move { std::future::poll_fn(|cx| driver.poll_close(cx)).await });
    let mut stream = client.send_request(request).await.unwrap();
    if !body.is_empty() {
        stream.send_data(Bytes::from(body)).await.unwrap();
    }
    stream.finish().await.unwrap();
    let response = tokio::time::timeout(Duration::from_secs(5), stream.recv_response())
        .await
        .unwrap()
        .unwrap();
    let mut body = Vec::new();
    while let Some(mut chunk) = stream.recv_data().await.unwrap() {
        let size = chunk.remaining();
        body.extend_from_slice(&chunk.copy_to_bytes(size));
    }
    drop(stream);
    drop(client);
    endpoint.close(0u32.into(), b"test complete");
    task.abort();
    let _ = task.await;
    (response.status(), body)
}
fn request(method: &str, authority: &str, path: &str, content_type: &str) -> http::Request<()> {
    http::Request::builder()
        .method(method)
        .uri(format!("https://{authority}{path}"))
        .version(http::Version::HTTP_3)
        .header("accept", "application/dns-message")
        .header("content-type", content_type)
        .body(())
        .unwrap()
}
fn wire_query() -> Vec<u8> {
    let mut message = Message::new(0, MessageType::Query, OpCode::Query);
    message.metadata.recursion_desired = true;
    message.add_query(Query::query(
        Name::from_ascii("allowed.h3.test.").unwrap(),
        RecordType::A,
    ));
    message.to_vec().unwrap()
}

#[tokio::test]
async fn h3_validates_http_requests_and_supports_get_and_post() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let f = fixture();
    let server = DnsServer::start(Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap())
        .await
        .unwrap();
    let address = server
        .actual_endpoints()
        .iter()
        .find(|e| e.transport == Transport::H3)
        .unwrap()
        .local_addr;
    let query = wire_query();
    let path = format!("/dns-query?dns={}", URL_SAFE_NO_PAD.encode(&query));
    for (method, path, body) in [
        ("POST", "/dns-query", query.clone()),
        ("GET", path.as_str(), vec![]),
    ] {
        let (code, bytes) = raw_request(
            address,
            &f.ca,
            request(method, "dns.example.test", path, "application/dns-message"),
            body,
        )
        .await;
        assert_eq!(code, http::StatusCode::OK);
        assert_eq!(
            support::addresses(&Message::from_vec(&bytes).unwrap()),
            vec!["192.0.2.55".parse::<std::net::IpAddr>().unwrap()]
        );
    }
    for (method, authority, path, content_type, body) in [
        (
            "POST",
            "alias.example.test",
            "/dns-query",
            "application/dns-message",
            query.clone(),
        ),
        (
            "POST",
            "dns.example.test",
            "/wrong",
            "application/dns-message",
            query.clone(),
        ),
        (
            "PUT",
            "dns.example.test",
            "/dns-query",
            "application/dns-message",
            query.clone(),
        ),
        (
            "POST",
            "dns.example.test",
            "/dns-query",
            "text/plain",
            query.clone(),
        ),
        (
            "GET",
            "dns.example.test",
            "/dns-query?dns=!!!",
            "application/dns-message",
            vec![],
        ),
        (
            "GET",
            "dns.example.test",
            "/dns-query?dns=AA&dns=AA",
            "application/dns-message",
            vec![],
        ),
        (
            "GET",
            "dns.example.test",
            path.as_str(),
            "application/dns-message",
            query,
        ),
        (
            "POST",
            "dns.example.test",
            "/dns-query",
            "application/dns-message",
            vec![0; 65536],
        ),
    ] {
        let (code, _) = raw_request(
            address,
            &f.ca,
            request(method, authority, path, content_type),
            body,
        )
        .await;
        assert_eq!(
            code,
            http::StatusCode::BAD_REQUEST,
            "{method} {authority}{path} {content_type}"
        );
    }
    server.stop_and_wait(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn h3_can_share_an_address_with_http2_and_plain_dns_keeps_working() {
    let mut f = fixture();
    // Select one port for both transport families; startup still owns the
    // actual binds and rejects any intervening collision.
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    f.config["doh_listener"] = f.config["h3_listener"].clone();
    f.config["doh_listener"]["bind"]["port"] = json!(address.port());
    f.config["h3_listener"]["bind"]["port"] = json!(address.port());
    drop(reservation);
    let server = DnsServer::start(Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        server
            .actual_endpoints()
            .iter()
            .filter(|e| e.local_addr == address)
            .count(),
        2
    );
    let answer = query(address, &f.ca, "dns.example.test", "allowed.h3.test.")
        .await
        .unwrap();
    assert_eq!(answer.response_code, ResponseCode::NoError);
    let answer = support::udp_query(
        "127.0.0.1".parse().unwrap(),
        server.bind_addr(),
        "allowed.h3.test.",
        RecordType::A,
    )
    .await;
    assert_eq!(answer.response_code, ResponseCode::NoError);
    server.stop_and_wait(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn h3_tracks_policy_reload_and_atomic_certificate_rotation() {
    let mut f = fixture();
    let server = DnsServer::start(Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap())
        .await
        .unwrap();
    let address = server
        .actual_endpoints()
        .iter()
        .find(|e| e.transport == Transport::H3)
        .unwrap()
        .local_addr;
    f.config["policy_revision"] = json!(2);
    f.config["profiles"]["adult"]
        .as_array_mut()
        .unwrap()
        .insert(
            0,
            json!({"effect":"deny","match":{"type":"exact","value":"allowed.h3.test"}}),
        );
    server
        .reload(&serde_json::to_vec(&f.config).unwrap(), chrono::Utc::now())
        .unwrap();
    let response = query(address, &f.ca, "dns.example.test", "allowed.h3.test.")
        .await
        .unwrap();
    assert_eq!(response.response_code, ResponseCode::NXDomain);
    let key_path = f.config["h3_listener"]["key_path"].as_str().unwrap();
    fs::write(key_path, "invalid private key").unwrap();
    assert!(server.reload_certificates().await.is_err());
    // Invalid material never displaces the active identity.
    assert!(
        query(address, &f.ca, "dns.example.test", "allowed.h3.test.")
            .await
            .is_ok()
    );
    let replacement = fixture();
    fs::copy(replacement.dir.join("key.pem"), key_path).unwrap();
    fs::copy(replacement.dir.join("cert.pem"), f.dir.join("cert.pem")).unwrap();
    server.reload_certificates().await.unwrap();
    assert!(query(
        address,
        &replacement.ca,
        "dns.example.test",
        "allowed.h3.test."
    )
    .await
    .is_ok());
    assert!(
        query(address, &f.ca, "dns.example.test", "allowed.h3.test.")
            .await
            .is_err()
    );
    server.stop_and_wait(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn disabled_h3_is_inert_and_failed_start_releases_all_earlier_binds() {
    let mut f = fixture();
    let reservation = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = reservation.local_addr().unwrap();
    f.config["h3_listener"]["bind"]["port"] = json!(address.port());
    f.config["h3_listener"]["enabled"] = json!(false);
    let server = DnsServer::start(Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap())
        .await
        .unwrap();
    assert!(!server
        .actual_endpoints()
        .iter()
        .any(|e| e.transport == Transport::H3));
    server.stop().await;
    f.config["h3_listener"]["enabled"] = json!(true);
    assert!(
        DnsServer::start(Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap())
            .await
            .is_err()
    );
    drop(reservation);
    let server = DnsServer::start(Config::parse(&serde_json::to_vec(&f.config).unwrap()).unwrap())
        .await
        .unwrap();
    server.stop_and_wait(Duration::from_secs(5)).await.unwrap();
}
