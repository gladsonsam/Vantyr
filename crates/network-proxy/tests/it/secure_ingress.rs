//! Real verified TLS on the client-to-proxy hop, with ordinary policy and
//! CONNECT still active. No host trust or device settings are changed.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;
use vantyr_network_filter::{compile, ListFormat, ListSource};
use vantyr_network_pki::{CaSigner, LeafRequest};
use vantyr_network_proxy::{ingress_tls::ListenerTlsConfig, ProxyServer};

use crate::support::{
    self, connect, read_head, status_line, EchoOrigin, HttpOrigin, NoDnsResolver, GOOD_AUTH,
};

struct Material(PathBuf);
impl Drop for Material {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct ConnectionClient(std::process::Child);
impl Drop for ConnectionClient {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().expect("owned connection client reaped");
    }
}

async fn client_interop(
    directory: &std::path::Path,
    outbound: vantyr_network_proxy::connection_profile::HttpOutbound<'_>,
    origin: std::net::SocketAddr,
) {
    // Validate the complete generated mobile profile with the actual pinned
    // maintained core. `check` creates no TUN, routes or host trust changes.
    let executable = std::env::var_os("VANTYR_TEST_SING_BOX").unwrap();
    let scope = vantyr_network_proxy::connection_profile::HomeNetwork::parse(&[
        "192.168.50.0/24".to_owned()
    ])
    .unwrap();
    for home in [None, Some(&scope)] {
        let profile = vantyr_network_proxy::connection_profile::MobileProfile::new(
            outbound.clone(),
            "127.0.0.1:53".parse().unwrap(),
            "app.test",
            home,
        )
        .unwrap();
        let file = directory.join("mobile-check.json");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        std::io::Write::write_all(
            &mut options.open(&file).unwrap(),
            &serde_json::to_vec(&profile).unwrap(),
        )
        .unwrap();
        let checked = std::process::Command::new(&executable)
            .args(["check", "-c"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "Maintained core rejected the complete mobile configuration: {}",
            String::from_utf8_lossy(&checked.stderr)
        );
        std::fs::remove_file(file).unwrap();
    }
    let Ok(executable) = std::env::var("VANTYR_TEST_SING_BOX") else {
        return;
    };
    let listen = support::free_addr();
    let config = serde_json::json!({
        "log":{"level":"error"},
        "inbounds":[{"type":"mixed","listen":listen.ip(),"listen_port":listen.port()}],
        "outbounds":[outbound], "route":{"final":"vantyr-web"}
    });
    let path = directory.join("connection-client.json");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    std::io::Write::write_all(
        &mut options.open(&path).unwrap(),
        &serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    let check = std::process::Command::new(&executable)
        .arg("check")
        .arg("-c")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "client rejected generated settings: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let log = std::fs::File::create(directory.join("connection-client.log")).unwrap();
    let mut child = ConnectionClient(
        std::process::Command::new(executable)
            .arg("run")
            .arg("-c")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let mut ready = false;
    for _ in 0..40 {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "connection client stopped during startup"
        );
        if tokio::net::TcpStream::connect(listen).await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready, "owned connection client did not become ready");
    for (host, expected) in [("origin.test", true), ("ads.test", false)] {
        let proxy = format!("http://{listen}");
        let url = format!("http://{host}:{}/interop", origin.port());
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new("curl")
                .args([
                    "--silent",
                    "--show-error",
                    "--fail",
                    "--noproxy",
                    "",
                    "--max-time",
                    "5",
                    "--proxy",
                    &proxy,
                    "--output",
                    "/dev/null",
                    "--write-out",
                    "%{http_code}",
                    &url,
                ])
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(
            output.status.success(),
            expected,
            "connection client request for {host}"
        );
        if expected {
            assert_eq!(output.stdout, b"200");
        }
    }
    drop(child);
}

#[tokio::test]
async fn home_web_encrypted_ingress_preserves_proxy_controls_and_bounds_handshake() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let now = time::OffsetDateTime::now_utc();
    let ca = CaSigner::generate(now, now + time::Duration::days(1)).unwrap();
    let mut request = LeafRequest::new(vec!["proxy.test".into()], vec![]);
    request.validity_secs = 300;
    let leaf = ca.issue_server_leaf(request).unwrap();
    let material =
        Material(std::env::temp_dir().join(format!("vantyr-proxy-tls-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&material.0).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&material.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let certificate = material.0.join("server.pem");
    let key = material.0.join("server.key");
    std::fs::write(&certificate, &leaf.cert_pem).unwrap();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    std::io::Write::write_all(&mut options.open(&key).unwrap(), &leaf.private_key_der).unwrap();
    let origin = HttpOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let mut config = support::test_config_with_limits(origin.addr, echo.addr, 8, 30);
    config
        .profiles
        .get_mut("restricted")
        .unwrap()
        .push(vantyr_network_proxy::RuleSpec {
            effect: vantyr_network_policy::Effect::Allow,
            matcher: vantyr_network_proxy::MatchSpec::Any,
            reason: None,
        });
    for host in ["ads.test", "exception.test"] {
        config
            .destinations
            .push(vantyr_network_proxy::DestinationConfig {
                host: host.into(),
                port: origin.addr.port(),
                pin: Some(origin.addr.to_string()),
            });
    }
    let filter = Arc::new(
        compile(
            9,
            &[
                ListSource {
                    id: "ads".into(),
                    format: ListFormat::Hosts,
                    bytes: b"ads.test\nexception.test\n",
                    source_url: None,
                },
                ListSource {
                    id: "exceptions".into(),
                    format: ListFormat::Abp,
                    bytes: b"@@||exception.test^$important\n@@||blocked.test^$important\n",
                    source_url: None,
                },
            ],
            None,
            &[],
        )
        .unwrap(),
    );
    config.transport_tls = Some(ListenerTlsConfig {
        certificate_file: certificate.to_str().unwrap().into(),
        private_key_file: key.to_str().unwrap().into(),
        handshake_timeout_secs: 1,
    });
    config
        .transport_tls
        .as_ref()
        .unwrap()
        .check_materials()
        .unwrap();
    let client = config.clients[0].clone();
    let proxy = ProxyServer::start_with_filter(config, NoDnsResolver, filter)
        .await
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(ca.public_cert_der().to_vec()))
        .unwrap();
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let connector = TlsConnector::from(Arc::new(tls));

    // A silent TLS peer is closed within its handshake budget.
    let mut stalled = connect(proxy.bind_addr()).await;
    let mut byte = [0];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), stalled.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    drop(stalled);

    let wrong_name = connector
        .connect(
            ServerName::try_from("wrong.test").unwrap(),
            connect(proxy.bind_addr()).await,
        )
        .await;
    assert!(wrong_name.is_err());
    assert_eq!(origin.connections(), 0);

    // No TLS trust bypass, plaintext fallback or HTTP authentication before TLS.
    let untrusted = TlsConnector::from(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth(),
    ));
    assert!(untrusted
        .connect(
            ServerName::try_from("proxy.test").unwrap(),
            connect(proxy.bind_addr()).await
        )
        .await
        .is_err());
    let mut plain = connect(proxy.bind_addr()).await;
    plain.write_all(format!("GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n", origin.addr.port()).as_bytes()).await.unwrap();
    let mut bytes = [0; 512];
    let read = tokio::time::timeout(Duration::from_secs(3), plain.read(&mut bytes))
        .await
        .unwrap();
    if let Ok(n) = read {
        assert!(!String::from_utf8_lossy(&bytes[..n]).starts_with("HTTP/"));
    }
    drop(plain);
    assert_eq!(origin.connections(), 0);

    let mut stream = connector
        .connect(
            ServerName::try_from("proxy.test").unwrap(),
            connect(proxy.bind_addr()).await,
        )
        .await
        .unwrap();
    stream.write_all(format!("GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test\r\nProxy-Authorization: {GOOD_AUTH}\r\nConnection: close\r\n\r\n", origin.addr.port()).as_bytes()).await.unwrap();
    assert_eq!(status_line(&read_head(&mut stream).await), 200);
    assert_eq!(origin.connections(), 1);
    assert!(!origin.seen.lock().unwrap()[0]
        .to_ascii_lowercase()
        .contains("proxy-authorization"));
    drop(stream);

    let mut denied = connector
        .connect(
            ServerName::try_from("proxy.test").unwrap(),
            connect(proxy.bind_addr()).await,
        )
        .await
        .unwrap();
    denied.write_all(format!("GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test\r\nProxy-Authorization: {}\r\nConnection: close\r\n\r\n", origin.addr.port(), support::WRONG_AUTH).as_bytes()).await.unwrap();
    assert_eq!(status_line(&read_head(&mut denied).await), 407);
    drop(denied);
    let mut blocked = connector
        .connect(
            ServerName::try_from("proxy.test").unwrap(),
            connect(proxy.bind_addr()).await,
        )
        .await
        .unwrap();
    blocked.write_all(format!("GET http://blocked.test:{}/ HTTP/1.1\r\nHost: blocked.test\r\nProxy-Authorization: {GOOD_AUTH}\r\nConnection: close\r\n\r\n", origin.addr.port()).as_bytes()).await.unwrap();
    assert_eq!(status_line(&read_head(&mut blocked).await), 403);
    assert_eq!(origin.connections(), 1);
    drop(blocked);

    // The shared DNS matcher also blocks HTTP and CONNECT before any egress.
    for method in ["GET", "CONNECT"] {
        let mut blocked = connector
            .connect(
                ServerName::try_from("proxy.test").unwrap(),
                connect(proxy.bind_addr()).await,
            )
            .await
            .unwrap();
        let target = if method == "GET" {
            format!("http://ads.test:{}/", origin.addr.port())
        } else {
            format!("ads.test:{}", origin.addr.port())
        };
        blocked.write_all(format!("{method} {target} HTTP/1.1\r\nHost: ads.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\nConnection: close\r\n\r\n", origin.addr.port()).as_bytes()).await.unwrap();
        assert_eq!(status_line(&read_head(&mut blocked).await), 403);
    }
    assert_eq!(origin.connections(), 1);
    let mut exception = connector
        .connect(
            ServerName::try_from("proxy.test").unwrap(),
            connect(proxy.bind_addr()).await,
        )
        .await
        .unwrap();
    exception.write_all(format!("GET http://exception.test:{}/ HTTP/1.1\r\nHost: exception.test\r\nProxy-Authorization: {GOOD_AUTH}\r\nConnection: close\r\n\r\n", origin.addr.port()).as_bytes()).await.unwrap();
    assert_eq!(status_line(&read_head(&mut exception).await), 200);
    drop(exception);
    assert_eq!(origin.connections(), 2);
    let snapshot = proxy.observations().snapshot(chrono::Utc::now());
    let list_blocks: Vec<_> = snapshot
        .events
        .iter()
        .filter(|event| event.filter_source.is_some())
        .collect();
    assert_eq!(list_blocks.len(), 2);
    for event in &list_blocks {
        let evidence = event.filter_source.as_ref().unwrap();
        assert_eq!(evidence.source_id, "ads");
        assert_eq!(evidence.source_kind, "list");
        assert_eq!(evidence.revision, 9);
        assert!(!event.allowed);
    }
    assert!(list_blocks.iter().any(|event| event.visibility
        == vantyr_network_proxy::observations::HttpVisibility::Connect
        && event.path.is_empty()));

    if std::env::var_os("VANTYR_TEST_SING_BOX").is_some() {
        client_interop(
            &material.0,
            vantyr_network_proxy::connection_profile::HttpOutbound::new(
                proxy.bind_addr(),
                "proxy.test",
                Some(ca.public_cert_pem()),
                uuid::Uuid::parse_str(&client.id).unwrap(),
                &client.token,
            )
            .unwrap(),
            origin.addr,
        )
        .await;
        assert_eq!(
            origin.connections(),
            3,
            "blocked client request made no egress"
        );
        let events = proxy.observations().snapshot(chrono::Utc::now());
        assert_eq!(
            events
                .events
                .iter()
                .filter(|event| event.filter_source.is_some())
                .count(),
            3
        );
    }

    let mut tunnel = connector
        .connect(
            ServerName::try_from("proxy.test").unwrap(),
            connect(proxy.bind_addr()).await,
        )
        .await
        .unwrap();
    tunnel.write_all(format!("CONNECT echo.test:{} HTTP/1.1\r\nHost: echo.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n", echo.addr.port(), echo.addr.port()).as_bytes()).await.unwrap();
    assert_eq!(status_line(&read_head(&mut tunnel).await), 200);
    tunnel.write_all(b"hello\r\n\r\n").await.unwrap();
    assert!(read_head(&mut tunnel).await.contains("hello"));
    drop(tunnel);
    let mut pending_handshake = connect(proxy.bind_addr()).await;
    // Let the proxy accept it: a connection still in the listen queue is reset
    // by the kernel when the listener closes, which is not what this checks.
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::timeout(Duration::from_secs(3), proxy.stop())
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), pending_handshake.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}
