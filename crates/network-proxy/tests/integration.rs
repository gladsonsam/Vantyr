//! Real-socket behaviour tests for Vantyr Proxy. All listeners are ephemeral
//! loopback sockets; no DNS, DHCP, router, firewall or CA state is touched.

mod support;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rama::http::headers::{HeaderEncode, ProxyAuthorization};
use rama::net::user::Basic;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vantyr_network_policy::Effect;
use vantyr_network_proxy::{Config, DestinationConfig, MatchSpec, ProxyServer, RuleSpec};

// Linux fixture isolation from accidental localhost-only port probes. This is
// not authentication against another local process. Never fall back to localhost.
fn isolated_loopback_ip() -> std::net::Ipv4Addr {
    static USED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeSet<std::net::Ipv4Addr>>,
    > = std::sync::OnceLock::new();
    let mut used = USED.get_or_init(Default::default).lock().unwrap();
    for _ in 0..64 {
        let id = uuid::Uuid::new_v4();
        let bytes = id.as_bytes();
        let ip = std::net::Ipv4Addr::new(127, 1 + bytes[0] % 254, bytes[1], 1 + bytes[2] % 254);
        if used.insert(ip) {
            return ip;
        }
    }
    panic!("could not allocate a distinct integration loopback address");
}

fn add_approved(config: &mut Config, host: &str, addr: std::net::SocketAddr) {
    config.destinations.push(DestinationConfig {
        host: host.into(),
        port: addr.port(),
        pin: Some(addr.to_string()),
    });
    config
        .profiles
        .get_mut("restricted")
        .unwrap()
        .push(RuleSpec {
            effect: Effect::Allow,
            matcher: MatchSpec::Suffix { value: host.into() },
            reason: None,
        });
}

fn http_get(authority: &str, path: &str, auth: Option<&str>) -> String {
    let auth = auth
        .map(|value| format!("Proxy-Authorization: {value}\r\n"))
        .unwrap_or_default();
    format!(
        "GET http://{authority}{path} HTTP/1.1\r\nHost: {authority}\r\n{auth}Connection: close\r\n\r\n"
    )
}

fn connect_req(host: &str, port: u16, auth: Option<&str>) -> String {
    let auth = auth
        .map(|value| format!("Proxy-Authorization: {value}\r\n"))
        .unwrap_or_default();
    format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n{auth}\r\n")
}

#[tokio::test]
async fn authenticated_http_forward_reaches_origin_and_strips_credentials() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_on(ip, origin.addr, echo.addr)).await;

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &http_get(
            &format!("origin.test:{}", origin.addr.port()),
            "/allowed?q=1",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    let head = read_head(&mut client).await;
    assert_eq!(status_line(&head), 200, "response was: {head:?}");
    assert!(head.to_ascii_lowercase().contains("content-length: 2"));
    assert_eq!(origin.connections(), 1, "exactly one origin dial");

    let seen = origin.seen.lock().unwrap().clone();
    let request = &seen[0];
    assert!(
        request.starts_with("GET /allowed?q=1 HTTP/1.1"),
        "{request:?}"
    );
    assert!(
        !request.to_ascii_lowercase().contains("proxy-authorization"),
        "Proxy-Authorization must never reach the origin"
    );
    assert!(
        !request.to_ascii_lowercase().contains("proxy-connection"),
        "proxy hop-by-hop headers must be stripped"
    );
    assert!(request.to_ascii_lowercase().contains("host: origin.test"));
    proxy.stop().await;
}

#[tokio::test]
async fn policy_denied_domain_and_unapproved_literals_never_contact_origin() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_on(ip, origin.addr, echo.addr)).await;

    for target in ["blocked.test", "not-approved.test", "169.254.169.254"] {
        let mut client = connect(proxy.bind_addr()).await;
        send(
            &mut client,
            &http_get(
                &format!("{target}:{}", origin.addr.port()),
                "/",
                Some(GOOD_AUTH),
            ),
        )
        .await;
        let head = read_head(&mut client).await;
        assert_eq!(status_line(&head), 403, "denied {target}: {head:?}");
    }
    assert_eq!(
        origin.connections(),
        0,
        "no origin contact for denied targets"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn missing_and_wrong_credentials_are_rejected_before_egress() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_on(ip, origin.addr, echo.addr)).await;

    for auth in [None, Some(WRONG_AUTH)] {
        let mut client = connect(proxy.bind_addr()).await;
        send(
            &mut client,
            &http_get(&format!("origin.test:{}", origin.addr.port()), "/", auth),
        )
        .await;
        let head = read_head(&mut client).await;
        assert_eq!(
            status_line(&head),
            407,
            "missing/wrong credential: {head:?}"
        );
        assert!(head
            .to_ascii_lowercase()
            .contains("proxy-authenticate: basic"));
    }
    assert_eq!(
        origin.connections(),
        0,
        "no origin contact without valid auth"
    );

    // A CONNECT handshake must not return 200 either.
    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &connect_req("echo.test", echo.addr.port(), None),
    )
    .await;
    let head = read_head(&mut client).await;
    assert_eq!(status_line(&head), 407, "unauthenticated CONNECT: {head:?}");
    assert_eq!(echo.connections(), 0, "no tunnel without valid auth");
    proxy.stop().await;
}

#[tokio::test]
async fn connect_tunnel_echoes_bytes_through_the_pinned_socket() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_on(ip, origin.addr, echo.addr)).await;

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &connect_req("echo.test", echo.addr.port(), Some(GOOD_AUTH)),
    )
    .await;
    let head = read_head(&mut client).await;
    assert_eq!(status_line(&head), 200, "CONNECT response: {head:?}");
    // Eager egress: the upstream socket is established before the 200 is sent.
    assert_eq!(
        echo.connections(),
        1,
        "egress must be dialled before CONNECT ack"
    );

    client.write_all(b"hello-vantyr").await.unwrap();
    let mut reply = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(3), client.read_exact(&mut reply))
        .await
        .expect("tunnel read timeout")
        .expect("tunnel read failed");
    assert_eq!(&reply, b"hello-vantyr");
    proxy.stop().await;
}

#[tokio::test]
async fn connect_to_private_metadata_and_mapped_literals_never_returns_200() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_on(ip, origin.addr, echo.addr)).await;

    for target in [
        "169.254.169.254",
        "10.0.0.1",
        "127.0.0.1",
        "[::ffff:169.254.169.254]",
        "[::ffff:127.0.0.1]",
        "not-approved.test",
    ] {
        let mut client = connect(proxy.bind_addr()).await;
        send(
            &mut client,
            &connect_req(target, echo.addr.port(), Some(GOOD_AUTH)),
        )
        .await;
        let head = read_head(&mut client).await;
        let code = status_line(&head);
        assert_ne!(
            code, 200,
            "CONNECT {target} must never be acknowledged: {head:?}"
        );
        assert!(
            code == 403 || code == 502 || code == 504 || code == 400,
            "unexpected failure code for {target}: {head:?}"
        );
    }
    assert_eq!(
        echo.connections(),
        0,
        "no tunnel may reach a denied destination"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn pinned_destination_ignores_a_hostile_rebinding_resolver() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let proxy = ProxyServer::start_with(
        test_config_on(ip, origin.addr, echo.addr),
        RebindingResolver {
            calls: calls.clone(),
        },
    )
    .await
    .unwrap();

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &connect_req("rebind.test", echo.addr.port(), Some(GOOD_AUTH)),
    )
    .await;
    let head = read_head(&mut client).await;
    assert_eq!(status_line(&head), 200, "pinned CONNECT: {head:?}");
    assert_eq!(
        echo.connections(),
        1,
        "only the pinned socket may be dialled"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "a pinned destination must not consult DNS at all"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn connection_limit_drops_excess_clients() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_with_limits_on(
        ip,
        origin.addr,
        echo.addr,
        1,
        60,
    ))
    .await;

    // The first accepted connection holds the only permit while idle.
    let holder = connect(proxy.bind_addr()).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut overflow = connect(proxy.bind_addr()).await;
    send(
        &mut overflow,
        &http_get(
            &format!("origin.test:{}", origin.addr.port()),
            "/",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    let result = tokio::time::timeout(Duration::from_millis(400), async {
        let mut buf = [0u8; 64];
        overflow.read(&mut buf).await
    })
    .await;
    match result {
        Err(_) => {}
        Ok(Ok(0)) => {}
        // A dropped socket may surface as EOF or as an immediate reset; both
        // mean the over-limit connection was not served.
        Ok(Err(_)) => {}
        Ok(Ok(n)) => panic!("over-limit connection returned {n} bytes"),
    }
    assert_eq!(origin.connections(), 0);
    drop(holder);
    proxy.stop().await;
}

#[tokio::test]
async fn idle_tunnel_is_bounded() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_with_limits_on(ip, origin.addr, echo.addr, 8, 1)).await;

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &connect_req("echo.test", echo.addr.port(), Some(GOOD_AUTH)),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);

    // With no byte progress the maintained relay closes the tunnel.
    tokio::time::sleep(Duration::from_millis(1400)).await;
    let mut buf = [0u8; 8];
    let closed = tokio::time::timeout(Duration::from_secs(2), client.read(&mut buf))
        .await
        .expect("idle tunnel read timeout");
    assert_eq!(closed.unwrap_or(0), 0, "idle tunnel must close");
    proxy.stop().await;
}

#[tokio::test]
async fn websocket_upgrade_is_rejected_honestly() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_on(ip, origin.addr, echo.addr)).await;

    let mut client = connect(proxy.bind_addr()).await;
    let request = format!(
        "GET http://origin.test/ws HTTP/1.1\r\nHost: origin.test\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n"
    );
    send(&mut client, &request).await;
    let head = read_head(&mut client).await;
    assert_eq!(
        status_line(&head),
        405,
        "upgrade must not silently pass: {head:?}"
    );
    assert_eq!(origin.connections(), 0);
    proxy.stop().await;
}

#[tokio::test]
async fn stalled_upstream_http_request_expires_and_releases_connection_permit() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let stall = StallOrigin::start_on(ip).await;
    let mut config = test_config_with_limits_on(ip, origin.addr, echo.addr, 1, 60);
    config.limits.request_timeout_secs = 1;
    config.destinations.push(DestinationConfig {
        host: "stall.test".into(),
        port: stall.addr.port(),
        pin: Some(stall.addr.to_string()),
    });
    config
        .profiles
        .get_mut("restricted")
        .unwrap()
        .push(RuleSpec {
            effect: Effect::Allow,
            matcher: MatchSpec::Suffix {
                value: "stall.test".into(),
            },
            reason: None,
        });
    config.validate().unwrap();
    let proxy = start_proxy(config).await;

    let mut first = connect(proxy.bind_addr()).await;
    let started = Instant::now();
    send(
        &mut first,
        &http_get(
            &format!("stall.test:{}", stall.addr.port()),
            "/",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    let head = read_head(&mut first).await;
    assert_eq!(status_line(&head), 504, "stalled upstream: {head:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "full request deadline must fire, not only connect timeout"
    );
    assert_eq!(stall.connections(), 1);
    drop(first);

    // The connection permit must have been released so a second client works.
    let mut second = connect(proxy.bind_addr()).await;
    send(
        &mut second,
        &http_get(
            &format!("origin.test:{}", origin.addr.port()),
            "/",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    let head = read_head(&mut second).await;
    assert_eq!(
        status_line(&head),
        200,
        "next request after deadline: {head:?}"
    );
    assert_eq!(origin.connections(), 1);
    proxy.stop().await;
}

#[tokio::test]
async fn header_count_size_and_body_limits_reject_before_origin_contact() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let mut config = test_config_with_limits_on(ip, origin.addr, echo.addr, 8, 60);
    config.limits.max_body_bytes = 1024;
    config.validate().unwrap();
    let proxy = start_proxy(config).await;

    let mut too_many = format!(
        "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test\r\nProxy-Authorization: {GOOD_AUTH}\r\n",
        origin.addr.port()
    );
    for index in 0..120 {
        too_many.push_str(&format!("X-Test-{index}: v\r\n"));
    }
    too_many.push_str("\r\n");
    let mut client = connect(proxy.bind_addr()).await;
    send(&mut client, &too_many).await;
    let head = read_head(&mut client).await;
    let code = status_line(&head);
    assert!(
        code == 400 || code == 431 || code == 0,
        "excess headers must not be forwarded: {head:?}"
    );
    drop(client);

    let oversized = format!(
        "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test\r\nProxy-Authorization: {GOOD_AUTH}\r\nX-Big: {}\r\n\r\n",
        origin.addr.port(),
        "v".repeat(40_000)
    );
    let mut client = connect(proxy.bind_addr()).await;
    send(&mut client, &oversized).await;
    let head = read_head(&mut client).await;
    let code = status_line(&head);
    assert!(
        code == 400 || code == 431 || code == 0,
        "oversized header must not be forwarded: {head:?}"
    );
    drop(client);

    let over_body = format!(
        "POST http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test\r\nProxy-Authorization: {GOOD_AUTH}\r\nContent-Length: 5000\r\n\r\n{}",
        origin.addr.port(),
        "x".repeat(5000)
    );
    let mut client = connect(proxy.bind_addr()).await;
    send(&mut client, &over_body).await;
    let head = read_head(&mut client).await;
    assert_ne!(
        status_line(&head),
        200,
        "oversized body must not succeed: {head:?}"
    );
    assert_eq!(
        origin.connections(),
        0,
        "no over-limit request reaches origin"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn stopping_the_proxy_closes_active_tunnels() {
    let ip = isolated_loopback_ip();
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let proxy = start_proxy(test_config_on(ip, origin.addr, echo.addr)).await;

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &connect_req("echo.test", echo.addr.port(), Some(GOOD_AUTH)),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);

    proxy.stop().await;
    let mut buf = [0u8; 8];
    let closed = tokio::time::timeout(Duration::from_secs(3), client.read(&mut buf))
        .await
        .expect("active tunnel must close on shutdown");
    assert_eq!(
        closed.unwrap_or(0),
        0,
        "active tunnel left running after stop"
    );
}

#[tokio::test]
async fn stalled_response_body_closes_and_releases_permit() {
    let ip = isolated_loopback_ip();
    let healthy = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let stall = StallBodyOrigin::start_on(ip).await;
    let mut config = test_config_with_limits_on(ip, healthy.addr, echo.addr, 1, 60);
    config.limits.request_timeout_secs = 1;
    add_approved(&mut config, "stallbody.test", stall.addr);
    config.validate().unwrap();
    let proxy = start_proxy(config).await;

    let mut first = connect(proxy.bind_addr()).await;
    send(
        &mut first,
        &http_get(
            &format!("stallbody.test:{}", stall.addr.port()),
            "/",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    let head = read_head(&mut first).await;
    assert_eq!(
        status_line(&head),
        200,
        "head arrives before the body: {head:?}"
    );
    assert_eq!(stall.connections(), 1);

    // A stalled body cannot produce a new status after the head; the socket
    // must close honestly and give up the single connection permit.
    let mut buf = [0u8; 16];
    let body = tokio::time::timeout(Duration::from_secs(3), first.read(&mut buf))
        .await
        .expect("stalled body must not hang");
    assert!(
        matches!(body, Ok(0) | Err(_)),
        "stalled body must close the connection"
    );
    drop(first);

    let mut second = connect(proxy.bind_addr()).await;
    send(
        &mut second,
        &http_get(
            &format!("origin.test:{}", healthy.addr.port()),
            "/",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    let head = read_head(&mut second).await;
    assert_eq!(
        status_line(&head),
        200,
        "second client after body stall: {head:?}"
    );
    assert_eq!(healthy.connections(), 1);
    proxy.stop().await;
}

#[tokio::test]
async fn silent_and_partial_header_clients_release_the_permit() {
    let ip = isolated_loopback_ip();
    let healthy = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let mut config = test_config_with_limits_on(ip, healthy.addr, echo.addr, 1, 60);
    config.limits.request_timeout_secs = 1;
    config.validate().unwrap();
    let proxy = start_proxy(config).await;

    for partial in [
        "",
        "GET / HTTP/1.1\r\nHost: origin.test\r\nX-Partial: v\r\n",
    ] {
        let mut silent = connect(proxy.bind_addr()).await;
        if !partial.is_empty() {
            send(&mut silent, partial).await;
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;

        let mut second = connect(proxy.bind_addr()).await;
        send(
            &mut second,
            &http_get(
                &format!("origin.test:{}", healthy.addr.port()),
                "/",
                Some(GOOD_AUTH),
            ),
        )
        .await;
        let head = read_head(&mut second).await;
        assert_eq!(
            status_line(&head),
            200,
            "second client after idle head: {head:?}"
        );
        drop(silent);
    }
    assert_eq!(healthy.connections(), 2);
    proxy.stop().await;
}

#[tokio::test]
async fn slow_request_body_is_bounded_and_releases_permit() {
    let ip = isolated_loopback_ip();
    let healthy = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let mut config = test_config_with_limits_on(ip, healthy.addr, echo.addr, 1, 60);
    config.limits.request_timeout_secs = 1;
    config.validate().unwrap();
    let proxy = start_proxy(config).await;

    let mut slow = connect(proxy.bind_addr()).await;
    let head = format!(
        "POST http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test\r\nProxy-Authorization: {GOOD_AUTH}\r\nContent-Length: 100000\r\n\r\n",
        healthy.addr.port()
    );
    send(&mut slow, &head).await;
    send(&mut slow, &"x".repeat(16)).await;
    let mut buf = [0u8; 64];
    let result = tokio::time::timeout(Duration::from_secs(3), slow.read(&mut buf))
        .await
        .expect("slow body must not hang");
    let text = String::from_utf8_lossy(&buf[..result.unwrap_or(0)]).to_string();
    assert!(
        text.is_empty() || status_line(&text) != 200,
        "a stalled request body must not succeed: {text:?}"
    );
    drop(slow);

    let mut second = connect(proxy.bind_addr()).await;
    send(
        &mut second,
        &http_get(
            &format!("origin.test:{}", healthy.addr.port()),
            "/",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    let head = read_head(&mut second).await;
    assert_eq!(
        status_line(&head),
        200,
        "second client after slow body: {head:?}"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn stalled_reader_is_bounded_and_releases_permit() {
    let ip = isolated_loopback_ip();
    let large = LargeOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let mut config = test_config_with_limits_on(ip, large.addr, echo.addr, 1, 60);
    config.limits.request_timeout_secs = 1;
    config.validate().unwrap();
    let proxy = start_proxy(config).await;

    // Send a valid request but never read the large response.
    let mut stalled = connect(proxy.bind_addr()).await;
    send(
        &mut stalled,
        &http_get(
            &format!("origin.test:{}", large.addr.port()),
            "/",
            Some(GOOD_AUTH),
        ),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(4200)).await;

    // A CONNECT proves the single permit was released by the stalled reader.
    let mut tunnel = connect(proxy.bind_addr()).await;
    send(
        &mut tunnel,
        &connect_req("echo.test", echo.addr.port(), Some(GOOD_AUTH)),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut tunnel).await), 200);
    proxy.stop().await;
}

fn basic_auth(id: &str, token: &str) -> String {
    let basic = Basic::try_from(format!("{id}:{token}").as_str()).unwrap();
    let mut values: Vec<rama::http::HeaderValue> = Vec::new();
    HeaderEncode::encode(&ProxyAuthorization(basic), &mut values);
    values[0].to_str().unwrap().to_owned()
}

#[tokio::test]
async fn per_client_profile_override_survives_on_http_and_connect() {
    let ip = isolated_loopback_ip();
    // Two bootstrap clients share ONE device. The device default allows
    // origin/echo and denies blocked; the narrow client override reverses that.
    const DEFAULT_ID: &str = "22222222-3333-4444-5555-666666666666";
    const NARROW_ID: &str = "33333333-4444-5555-6666-777777777777";
    let origin = HttpOrigin::start_on(ip).await;
    let echo = EchoOrigin::start_on(ip).await;
    let value = serde_json::json!({
        "household_id": "11111111-2222-3333-4444-555555555555",
        "policy_revision": 1,
        "bind": { "address": ip.to_string(), "port": 0 },
        "limits": { "max_connections": 128, "max_header_bytes": 16384,
            "max_body_bytes": 65536, "connect_timeout_ms": 1000,
            "request_timeout_secs": 2, "tunnel_idle_secs": 60 },
        "profiles": {
            "restricted": [
                { "effect": "allow", "match": { "type": "suffix", "value": "origin.test" } },
                { "effect": "allow", "match": { "type": "suffix", "value": "echo.test" } },
                { "effect": "deny",  "match": { "type": "suffix", "value": "blocked.test" } }
            ],
            "narrow": [
                { "effect": "deny",  "match": { "type": "suffix", "value": "origin.test" } },
                { "effect": "deny",  "match": { "type": "suffix", "value": "echo.test" } },
                { "effect": "allow", "match": { "type": "suffix", "value": "blocked.test" } }
            ]
        },
        "default_device_profile": "restricted",
        "devices": [{
            "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "default_profile": "restricted"
        }],
        "clients": [
            { "id": DEFAULT_ID, "token": "vantyr-proxy-bootstrap-token-0001",
              "device_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee" },
            { "id": NARROW_ID, "token": "vantyr-proxy-bootstrap-token-0002",
              "device_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "profile": "narrow" }
        ],
        "destinations": [
            { "host": "origin.test",  "port": origin.addr.port(), "pin": origin.addr.to_string() },
            { "host": "echo.test",    "port": echo.addr.port(),   "pin": echo.addr.to_string() },
            { "host": "blocked.test", "port": origin.addr.port(), "pin": origin.addr.to_string() }
        ]
    });
    let config = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(
        config.device_for(&config.clients[1]).default_profile,
        "narrow"
    );
    let proxy = start_proxy(config).await;
    let narrow = basic_auth(NARROW_ID, "vantyr-proxy-bootstrap-token-0002");
    let default_client = basic_auth(DEFAULT_ID, "vantyr-proxy-bootstrap-token-0001");

    // HTTP: narrow denies an origin the device default allows.
    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &http_get(
            &format!("origin.test:{}", origin.addr.port()),
            "/",
            Some(&narrow),
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 403);
    // HTTP: the override also allows what the device default denies.
    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &http_get(
            &format!("blocked.test:{}", origin.addr.port()),
            "/",
            Some(&narrow),
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);
    // HTTP: the default-profile client keeps its original behaviour.
    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &http_get(
            &format!("origin.test:{}", origin.addr.port()),
            "/",
            Some(&default_client),
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);
    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &http_get(
            &format!("blocked.test:{}", origin.addr.port()),
            "/",
            Some(&default_client),
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 403);

    // CONNECT: the override applies before the tunnel is acknowledged.
    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &connect_req("echo.test", echo.addr.port(), Some(&narrow)),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 403);
    assert_eq!(echo.connections(), 0, "no tunnel for the narrow client");
    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &connect_req("echo.test", echo.addr.port(), Some(&default_client)),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);
    assert_eq!(echo.connections(), 1);
    proxy.stop().await;
}
