//! Write-transport contract tests against local TLS fixtures. Certificates are
//! generated in-test with rcgen; a trusted local CA is added to reqwest's
//! verifier via `tls_certs_merge`, never by disabling verification. No live
//! controller is contacted and no host trust, firewall, DNS or CA state changes.

use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use axum::{
    body::to_bytes,
    extract::Request,
    http::StatusCode,
    response::{IntoResponse, Redirect},
    routing::put,
    Router,
};
use serde_json::{json, Value};
use vantyr_network_unifi::{
    transport::WriteTransport, update::NetworkUpdate, ApiKey, ControllerConfig, Error,
    HttpTransport, LOCAL_BASE_PATH,
};

use crate::support::{spawn_router, spawn_router_with_cert, test_cert};

const SITE: &str = "11111111-1111-4111-8111-111111111111";
const NETWORK: &str = "22222222-2222-4222-8222-222222222222";
const PUT_PATH: &str = "/proxy/network/integration/v1/sites/{siteId}/networks/{networkId}";

fn test_config(base: &str, ca: &str) -> ControllerConfig {
    ControllerConfig::from_base_url_allow_hostname(
        base,
        ApiKey::new("super-secret-key"),
        vec![SITE.to_owned()],
    )
    .unwrap()
    .with_trusted_ca_pem(ca.to_owned())
}

fn gateway_raw() -> Value {
    json!({
        "id": NETWORK,
        "name": "Home",
        "management": "GATEWAY",
        "vlanId": 20,
        "enabled": true,
        "default": false,
        "metadata": {"owner": "system"},
        "cellularBackupEnabled": false,
        "internetAccessEnabled": true,
        "isolationEnabled": false,
        "mdnsForwardingEnabled": false,
        "zoneId": "11111111-1111-4111-8111-111111111111",
        "ipv4Configuration": {
            "autoScaleEnabled": true,
            "hostIpAddress": "192.168.1.1",
            "prefixLength": 24,
            "dhcpConfiguration": {
                "mode": "SERVER",
                "ipAddressRange": {"start": "192.168.1.100", "stop": "192.168.1.200"},
                "leaseTimeSeconds": 86400,
                "pingConflictDetectionEnabled": false,
                "dnsServerIpAddressesOverride": ["10.0.0.10"],
                "wpadUrl": "http://proxy.local/wpad.dat"
            }
        },
        "ipv6Configuration": {
            "interfaceType": "PREFIX_DELEGATION",
            "prefixDelegationWanInterfaceId": "wan-1",
            "clientAddressAssignment": {"slaacEnabled": true},
            "dnsServerIpAddressesOverride": ["fd00::10"],
            "routerAdvertisement": {"priority": "MEDIUM"}
        }
    })
}

fn switch_raw() -> Value {
    json!({
        "id": NETWORK,
        "name": "Home",
        "management": "SWITCH",
        "vlanId": 30,
        "enabled": true,
        "default": false,
        "metadata": {"owner": "system"},
        "cellularBackupEnabled": false,
        "deviceId": "33333333-3333-4333-8333-333333333333",
        "isolationEnabled": false,
        "ipv4Configuration": {
            "autoScaleEnabled": true,
            "hostIpAddress": "10.20.0.1",
            "prefixLength": 24,
            "dhcpConfiguration": {
                "mode": "SERVER",
                "ipAddressRange": {"start": "10.20.0.100", "stop": "10.20.0.200"},
                "leaseTimeSeconds": 3600
            }
        }
    })
}

fn unmanaged_raw() -> Value {
    json!({
        "id": NETWORK,
        "name": "Home",
        "management": "UNMANAGED",
        "vlanId": 40,
        "enabled": true,
        "default": false,
        "metadata": {"owner": "system"}
    })
}

fn with<F>(base: Value, change: F) -> Value
where
    F: FnOnce(&mut Value),
{
    let mut value = base;
    change(&mut value);
    value
}

type Calls = Arc<Mutex<Vec<(String, String, Option<String>, Option<String>, Value)>>>;

#[tokio::test]
async fn put_uses_exact_endpoint_header_and_preserves_update_fields() {
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let router = Router::new().route(
        PUT_PATH,
        put({
            let recorded = recorded.clone();
            move |request: Request| {
                let calls = recorded.clone();
                async move {
                    let method = request.method().to_string();
                    let uri = request.uri().to_string();
                    let key = request
                        .headers()
                        .get("x-api-key")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    let content_type = request
                        .headers()
                        .get("content-type")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    let bytes = to_bytes(request.into_body(), usize::MAX).await.unwrap();
                    let sent: Value = serde_json::from_slice(&bytes).unwrap();
                    calls
                        .lock()
                        .unwrap()
                        .push((method, uri, key, content_type, sent.clone()));
                    axum::Json(sent).into_response()
                }
            }
        }),
    );
    let (base, ca, _server) = spawn_router(router).await;
    let config = test_config(&base, &ca);
    let transport = HttpTransport::new(&config).unwrap();
    let update = NetworkUpdate::from_observation(&gateway_raw()).unwrap();

    assert_eq!(update.management(), "GATEWAY");
    assert_eq!(update.source_network_id(), NETWORK);
    assert!(update.as_json().get("id").is_none());
    assert!(update.as_json().get("default").is_none());
    assert!(update.as_json().get("metadata").is_none());
    assert_eq!(update.as_json()["mdnsForwardingEnabled"], false);
    assert_eq!(
        update.as_json()["ipv4Configuration"]["dhcpConfiguration"]["wpadUrl"],
        "http://proxy.local/wpad.dat"
    );

    let response = transport.put_network(SITE, NETWORK, &update).await.unwrap();
    assert_eq!(response.status, 200);
    let recorded_calls = { calls.lock().unwrap().clone() };
    assert_eq!(recorded_calls.len(), 1);
    let (method, uri, key, content_type, body) = &recorded_calls[0];
    assert_eq!(method, "PUT");
    assert_eq!(
        uri,
        &format!("{LOCAL_BASE_PATH}/v1/sites/{SITE}/networks/{NETWORK}")
    );
    assert_eq!(key.as_deref(), Some("super-secret-key"));
    assert_eq!(content_type.as_deref(), Some("application/json"));
    assert_eq!(body, update.as_json());
}

#[tokio::test]
async fn wrong_site_or_ids_are_rejected_before_io() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let router = Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async { StatusCode::OK.into_response() }
    });
    let (base, ca, _server) = spawn_router(router).await;
    let config = test_config(&base, &ca);
    let transport = HttpTransport::new(&config).unwrap();
    let update = NetworkUpdate::from_observation(&gateway_raw()).unwrap();

    assert!(matches!(
        transport
            .put_network("99999999-9999-4999-8999-999999999999", NETWORK, &update)
            .await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert!(matches!(
        transport.put_network(SITE, "../x", &update).await,
        Err(Error::InvalidConfig(_))
    ));
    assert!(matches!(
        transport
            .put_network(SITE, "22222222-2222-4222-8222-222222222223", &update)
            .await,
        Err(Error::InvalidConfig(_))
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn unsupported_unknown_and_malformed_update_shapes_are_rejected() {
    // All three documented shapes are accepted when valid.
    for valid in [gateway_raw(), switch_raw(), unmanaged_raw()] {
        assert!(NetworkUpdate::from_observation(&valid).is_ok());
    }

    let cases: Vec<(&str, Value)> = vec![
        (
            "unknown management",
            with(gateway_raw(), |v| v["management"] = json!("ROUTER")),
        ),
        (
            "missing required gateway field",
            with(gateway_raw(), |v| {
                v.as_object_mut().unwrap().remove("internetAccessEnabled");
            }),
        ),
        (
            "missing gateway IPv4 configuration",
            with(gateway_raw(), |v| {
                v.as_object_mut().unwrap().remove("ipv4Configuration");
            }),
        ),
        (
            "unknown field",
            with(gateway_raw(), |v| {
                v["customFutureField"] = json!({"unsafe": true});
            }),
        ),
        (
            "unknown nested field",
            with(gateway_raw(), |v| {
                v["ipv4Configuration"]["dhcpConfiguration"]["customFutureField"] = json!(true);
            }),
        ),
        (
            "malformed optional field",
            with(gateway_raw(), |v| {
                v["mdnsForwardingEnabled"] = json!({"not": "a boolean"});
            }),
        ),
        (
            "switch field on gateway",
            with(gateway_raw(), |v| {
                v["deviceId"] = json!("33333333-3333-4333-8333-333333333333");
            }),
        ),
        (
            "wrong scalar type",
            with(gateway_raw(), |v| v["enabled"] = json!("yes")),
        ),
        (
            "vlan out of range",
            with(gateway_raw(), |v| v["vlanId"] = json!(5000)),
        ),
        (
            "unknown DHCP mode",
            with(gateway_raw(), |v| {
                v["ipv4Configuration"]["dhcpConfiguration"]["mode"] = json!("CLIENT");
            }),
        ),
        (
            "gateway DHCP server missing ping detection",
            with(gateway_raw(), |v| {
                v["ipv4Configuration"]["dhcpConfiguration"]
                    .as_object_mut()
                    .unwrap()
                    .remove("pingConflictDetectionEnabled");
            }),
        ),
        (
            "unknown IPv6 interface type",
            with(gateway_raw(), |v| {
                v["ipv6Configuration"]["interfaceType"] = json!("LINK_LOCAL");
            }),
        ),
        (
            "static IPv6 missing host address",
            with(gateway_raw(), |v| {
                v["ipv6Configuration"] = json!({
                    "interfaceType": "STATIC",
                    "prefixLength": 64,
                    "clientAddressAssignment": {"slaacEnabled": true}
                });
            }),
        ),
        (
            "switch missing device id",
            with(switch_raw(), |v| {
                v.as_object_mut().unwrap().remove("deviceId");
            }),
        ),
        (
            "gateway-only wpadUrl on switch",
            with(switch_raw(), |v| {
                v["ipv4Configuration"]["dhcpConfiguration"]["wpadUrl"] =
                    json!("http://proxy.local");
            }),
        ),
        (
            "IPv6 on switch",
            with(switch_raw(), |v| {
                v["ipv6Configuration"] = json!({"interfaceType": "STATIC"});
            }),
        ),
        (
            "managed fields on unmanaged",
            with(unmanaged_raw(), |v| {
                v["ipv4Configuration"] = json!({});
            }),
        ),
    ];
    for (name, raw) in cases {
        assert!(
            NetworkUpdate::from_observation(&raw).is_err(),
            "accepted {name}"
        );
    }
}

#[tokio::test]
async fn oversized_request_body_is_rejected_before_io() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let router = Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async { StatusCode::OK.into_response() }
    });
    let (base, ca, _server) = spawn_router(router).await;
    let config = test_config(&base, &ca)
        .with_limits(Duration::from_secs(5), 1024, 100, 100)
        .unwrap();
    let transport = HttpTransport::new(&config).unwrap();
    let raw = with(gateway_raw(), |v| {
        v["name"] = json!("x".repeat(2000));
    });
    let update = NetworkUpdate::from_observation(&raw).unwrap();

    assert!(matches!(
        transport.put_network(SITE, NETWORK, &update).await,
        Err(Error::LimitExceeded(_))
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn auth_and_server_statuses_are_mapped_without_leaking_the_key() {
    for (status, expected) in [
        (StatusCode::UNAUTHORIZED, "AuthDenied"),
        (StatusCode::FORBIDDEN, "AuthDenied"),
        (StatusCode::NOT_FOUND, "Missing"),
        (StatusCode::METHOD_NOT_ALLOWED, "Unsupported"),
        (StatusCode::NOT_IMPLEMENTED, "Unsupported"),
        (StatusCode::INTERNAL_SERVER_ERROR, "Unavailable"),
    ] {
        let router =
            Router::new().route(PUT_PATH, put(move || async move { status.into_response() }));
        let (base, ca, _server) = spawn_router(router).await;
        let config = test_config(&base, &ca);
        let transport = HttpTransport::new(&config).unwrap();
        let update = NetworkUpdate::from_observation(&gateway_raw()).unwrap();
        let error = format!(
            "{:?}",
            transport
                .put_network(SITE, NETWORK, &update)
                .await
                .unwrap_err()
        );
        assert!(error.contains(expected), "status {status} gave {error}");
        assert!(!error.contains("super-secret-key"));
    }
}

#[tokio::test]
async fn redirects_are_refused_not_followed() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let router = Router::new()
        .route(
            PUT_PATH,
            put(|| async { Redirect::temporary("https://evil.invalid/steal").into_response() }),
        )
        .fallback(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async { StatusCode::OK.into_response() }
        });
    let (base, ca, _server) = spawn_router(router).await;
    let config = test_config(&base, &ca);
    let transport = HttpTransport::new(&config).unwrap();
    let update = NetworkUpdate::from_observation(&gateway_raw()).unwrap();

    assert!(matches!(
        transport.put_network(SITE, NETWORK, &update).await,
        Err(Error::Transport("network update"))
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn tls_verification_rejects_untrusted_ca_and_wrong_name_without_bypass() {
    let router = Router::new().route(PUT_PATH, put(|| async { StatusCode::OK }));
    let (base, ca, _server) = spawn_router(router.clone()).await;
    let update = NetworkUpdate::from_observation(&gateway_raw()).unwrap();

    let no_ca = ControllerConfig::from_base_url_allow_hostname(
        &base,
        ApiKey::new("super-secret-key"),
        vec![SITE.to_owned()],
    )
    .unwrap();
    let transport = HttpTransport::new(&no_ca).unwrap();
    assert!(matches!(
        transport.put_network(SITE, NETWORK, &update).await,
        Err(Error::Transport("network update"))
    ));

    // Same trusted CA, but the leaf is issued for another name: verification
    // must still fail on hostname mismatch.
    let (wrong_name_base, wrong_name_ca, _wrong_name_server) =
        spawn_router_with_cert(router.clone(), test_cert("other.invalid")).await;
    let wrong_name_config = test_config(&wrong_name_base, &wrong_name_ca);
    let transport = HttpTransport::new(&wrong_name_config).unwrap();
    assert!(matches!(
        transport.put_network(SITE, NETWORK, &update).await,
        Err(Error::Transport("network update"))
    ));

    let trusted = test_config(&base, &ca);
    let transport = HttpTransport::new(&trusted).unwrap();
    assert!(transport.put_network(SITE, NETWORK, &update).await.is_ok());
}

#[tokio::test]
async fn debug_and_errors_never_expose_key_or_body_values() {
    let config = ControllerConfig::from_base_url_allow_hostname(
        "https://localhost:1/proxy/network/integration",
        ApiKey::new("super-secret-key"),
        vec![SITE.to_owned()],
    )
    .unwrap();
    let transport = HttpTransport::new(&config).unwrap();
    let update = NetworkUpdate::from_observation(&gateway_raw()).unwrap();

    for text in [
        format!("{:?}", config),
        format!("{:?}", transport),
        format!("{:?}", update),
    ] {
        assert!(!text.contains("super-secret-key"));
        assert!(!text.contains("http://proxy.local/wpad.dat"));
        assert!(!text.contains("customFutureField"));
    }

    let error = transport
        .put_network("site-not-allowed", NETWORK, &update)
        .await
        .unwrap_err();
    let text = format!("{:?} {}", error, error);
    assert!(!text.contains("super-secret-key"));
    assert!(!text.contains("http://proxy.local/wpad.dat"));
    assert!(!text.contains("customFutureField"));
}

#[tokio::test]
async fn visibility_reads_verified_router_clients_and_windowed_application_statistics() {
    use vantyr_network_unifi::session::{SessionClient, SessionConfig};
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let records = seen.clone();
    let app=Router::new().fallback(move |request:Request|{let records=records.clone();async move{
        let path=request.uri().path().to_owned();records.lock().unwrap().push(path.clone());
        if path=="/api/auth/login" {return ([(axum::http::header::SET_COOKIE,"TOKEN=visibility; Secure; HttpOnly; Path=/")],axum::Json(json!({"meta":{"rc":"ok"},"data":[]}))).into_response()}
        assert_eq!(request.method(),axum::http::Method::GET);
        assert!(request.headers()["cookie"].to_str().unwrap().contains("TOKEN=visibility"));
        if path.ends_with("/stat/sta") {return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"_id":"fixture-client","mac":"AA:BB:CC:11:22:33","hostname":"Phone","ip":"192.168.20.10","network_id":NETWORK,"is_wired":false,"last_seen":chrono::Utc::now().timestamp()}]})).into_response()}
        if path==format!("/proxy/network/v2/api/site/{SITE}/traffic") {
            let query:std::collections::BTreeMap<String,String>=url::form_urlencoded::parse(request.uri().query().unwrap().as_bytes()).into_owned().collect();
            assert_eq!(query["includeUnidentified"],"true");assert_eq!(query["end"].parse::<i64>().unwrap()-query["start"].parse::<i64>().unwrap(),86_400_000);
            let usage=json!([{"category":20,"application":185,"bytes_received":1000,"bytes_transmitted":25}]);
            return axum::Json(json!({"client_usage_by_app":[{"client":{"mac":"aa:bb:cc:11:22:33"},"usage_by_app":usage}],"total_usage_by_app":usage})).into_response()
        }
        StatusCode::NOT_FOUND.into_response()
    }});
    let (base, ca, _owned) = spawn_router(app).await;
    let client = SessionClient::new(
        SessionConfig::new(
            base.trim_end_matches(LOCAL_BASE_PATH),
            "parent".into(),
            "fixture-only".into(),
            vec![SITE.into()],
            true,
        )
        .unwrap()
        .with_trusted_ca_pem(ca),
    )
    .unwrap();
    let result = client.network_visibility(SITE).await.unwrap();
    assert_eq!(result.traffic_status, "available");
    assert_eq!(result.clients.len(), 1);
    assert_eq!(
        result.clients[0].applications[0].name.as_deref(),
        Some("SSL/TLS")
    );
    assert_eq!(result.clients[0].applications[0].received_bytes, 1000);
    assert_eq!(result.clients[0].canonical_key, "aabbcc112233");
    let before = seen.lock().unwrap().len();
    assert!(matches!(
        client.network_visibility("wrong").await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert_eq!(seen.lock().unwrap().len(), before);
}
