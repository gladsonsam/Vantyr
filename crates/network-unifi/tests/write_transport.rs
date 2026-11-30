//! Write-transport contract tests against local TLS fixtures. Certificates are
//! generated in-test with rcgen; a trusted local CA is added to reqwest's
//! verifier via `tls_certs_merge`, never by disabling verification. No live
//! controller is contacted and no host trust, firewall, DNS or CA state changes.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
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
    serve::Listener,
    Router,
};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose, SanType};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer},
    ServerConfig,
};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use vantyr_network_unifi::{
    transport::WriteTransport, update::NetworkUpdate, ApiKey, ControllerConfig, Error,
    HttpTransport, LOCAL_BASE_PATH,
};

const SITE: &str = "11111111-1111-4111-8111-111111111111";
const NETWORK: &str = "22222222-2222-4222-8222-222222222222";
const PUT_PATH: &str = "/proxy/network/integration/v1/sites/{siteId}/networks/{networkId}";

#[tokio::test]
async fn provisioning_inventory_uses_verified_scoped_read_only_session_paths() {
    use vantyr_network_unifi::session::{SessionClient, SessionConfig};
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let observed = calls.clone();
    let router = Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        async move {
            let path = request.uri().path().to_owned();
            observed.lock().unwrap().push(path.clone());
            if path == "/api/auth/login" {
                assert_eq!(request.method(), axum::http::Method::POST);
                return (
                    [("set-cookie", "TOKEN=provision-session; Secure; HttpOnly; Path=/"),
                     ("x-csrf-token", "provision-csrf")],
                    axum::Json(json!({"meta":{"rc":"ok"},"data":[]})),
                ).into_response();
            }
            assert_eq!(request.method(), axum::http::Method::GET, "inventory must not mutate");
            assert!(request.headers()["cookie"].to_str().unwrap().contains("TOKEN=provision-session"));
            assert_eq!(request.headers()["x-csrf-token"], "provision-csrf");
            let rows = match path.as_str() {
                "/proxy/network/api/s/default/rest/networkconf" => json!([{
                    "_id":"lan", "name":"Home", "purpose":"corporate", "enabled":true,
                    "ip_subnet":"192.168.1.1/24", "vlan_enabled":false,
                    "dhcpd_enabled":true,"ipv6_interface_type":"none"
                }]),
                "/proxy/network/api/s/default/rest/wlanconf" => json!([{
                    "name":"Home Wi-Fi", "x_passphrase":"never-project-this-key"
                }]),
                "/proxy/network/api/s/default/list/usergroup" => json!([{"_id":"users", "name":"Users"}]),
                "/proxy/network/api/s/default/list/wlangroup" => json!([{"_id":"wlans", "name":"Wi-Fi"}]),
                "/proxy/network/api/s/default/get/setting" => json!([
                    {"key":"teleport","subnet_cidr":"192.168.2.0/24","x_password":"never-project-vpn-secret"},
                    {"key":"guest_access","restricted_subnet_1":"192.168.0.0/16"}
                ]),
                "/proxy/network/v2/api/site/default/apgroups" => {
                    return axum::Json(json!([{"_id":"aps", "name":"Access points"}])).into_response();
                }
                _ => panic!("unexpected inventory path"),
            };
            axum::Json(json!({"meta":{"rc":"ok"},"data":rows})).into_response()
        }
    });
    let (base, ca, _owned) = spawn_router(router).await;
    let root = base.trim_end_matches("/proxy/network/integration");
    let config = SessionConfig::new(
        root,
        "parent".into(),
        "test-only-password".into(),
        vec!["default".into()],
        true,
    )
    .unwrap()
    .with_trusted_ca_pem(ca);
    let client = SessionClient::new(config).unwrap();
    assert!(matches!(
        client.provisioning_inventory("other").await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert!(
        calls.lock().unwrap().is_empty(),
        "scope must be checked before login"
    );
    let inventory = client.provisioning_inventory("default").await.unwrap();
    assert_eq!(inventory.networks[0].id, "lan");
    assert_eq!(inventory.ap_groups[0].id, "aps");
    assert_eq!(calls.lock().unwrap().len(), 7);
    let projected = serde_json::to_string(&inventory.networks).unwrap();
    assert!(!projected.contains("never-project-this-key") && !projected.contains("passphrase"));
}

struct TestCert {
    ca_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

#[tokio::test]
async fn creation_preflight_and_single_attempt_writes_keep_wifi_disabled_and_unknown_ack_uncertain()
{
    use vantyr_network_unifi::{
        session::{SessionClient, SessionConfig},
        session_provision::{NetworkDraft, NetworkSelection, ProvisioningDraft, WifiDraft},
        session_provision_execute::{CreationPlan, CONTRACT},
        ControllerIdentity,
    };
    struct Fixture {
        networks: Vec<Value>,
        wifi: Vec<Value>,
        posts: usize,
        omit_id: bool,
        reject_network: bool,
        reserved: Vec<Value>,
        settings: Value,
        patches: Vec<(String, Value)>,
    }
    let state = Arc::new(Mutex::new(Fixture {
        networks: vec![],
        wifi: vec![],
        posts: 0,
        omit_id: false,
        reject_network: false,
        reserved: vec![json!({"key":"teleport","subnet_cidr":"192.168.2.0/24"})],
        settings: json!({"_id":"portal","site_id":"fixture-site","key":"guest_access","portal_enabled":false,
            "auth":"none","custom_ip":"","portal_use_hostname":false,"redirect_to_https":false,"redirect_https":false}),
        patches: vec![],
    }));
    let controller = state.clone();
    let router=Router::new().fallback(move |request:Request| {
        let controller=controller.clone();
        async move {
            let path=request.uri().path().to_owned();
            if path=="/api/auth/login" {
                return ([("set-cookie","TOKEN=create-session; Secure; HttpOnly; Path=/"),
                    ("x-csrf-token","create-csrf")],axum::Json(json!({"meta":{"rc":"ok"},"data":[]}))).into_response();
            }
            assert!(request.headers()["cookie"].to_str().unwrap().contains("TOKEN=create-session"));
            assert_eq!(request.headers()["x-csrf-token"],"create-csrf");
            if request.method()==axum::http::Method::POST {
                let mut body:Value=serde_json::from_slice(&to_bytes(request.into_body(),4096).await.unwrap()).unwrap();
                let mut state=controller.lock().unwrap();state.posts+=1;
                if state.reject_network {
                    assert_eq!(path,"/proxy/network/api/s/default/rest/networkconf");
                    return (StatusCode::BAD_REQUEST,axum::Json(json!({"meta":{"rc":"error","msg":"api.err.InvalidValue"},"private":"never-return-controller-secrets"}))).into_response();
                }
                let id=if path=="/proxy/network/api/s/default/rest/networkconf" {
                    assert_eq!(body["dhcpd_dns_1"],"10.77.0.53");
                    assert_eq!(body["dhcpd_leasetime"],86400,"new networks must include the standard DHCP lease duration");
                    assert_eq!(body["gateway_type"],"default");
                    assert_eq!(body["ipv6_interface_type"],"none");
                    assert_eq!(body["dhcpdv6_enabled"],false);
                    body.as_object_mut().unwrap().remove("dhcpdv6_enabled"); // Actual UniFi disabled-field readback.
                    body["_id"]=json!("created-lan");body["site_id"]=json!("fixture-site");state.networks.push(body.clone());"created-lan"
                }else if path=="/proxy/network/api/s/default/add/wlanconf" {
                    assert_eq!(body["enabled"],false,"new Wi-Fi must not broadcast during preparation");
                    assert_eq!(body["networkconf_id"],"created-lan");
                    assert_eq!(body["security"],"wpapsk");
                    assert_eq!(body["wlangroup_id"],"000000000000000000000001");
                    body.as_object_mut().unwrap().remove("wlangroup_id");
                    assert_eq!(body["x_passphrase"],"generated-test-only-key-0123456789");
                    body["_id"]=json!(if state.omit_id {"unknown-wifi"}else{"created-wifi"});body["site_id"]=json!("fixture-site");
                    state.wifi.push(body.clone());"created-wifi"
                }else{panic!("unexpected POST")};
                let data=if state.omit_id {json!([])}else{json!([{"_id":id}])};
                return axum::Json(json!({"meta":{"rc":"ok"},"data":data})).into_response();
            }
            if request.method()==axum::http::Method::PUT {
                let body:Value=serde_json::from_slice(&to_bytes(request.into_body(),4096).await.unwrap()).unwrap();
                let mut state=controller.lock().unwrap();state.patches.push((path.clone(),body.clone()));
                assert!(!body.to_string().contains("x_passphrase"),"activation must not resend or expose keys");
                if path=="/proxy/network/api/s/default/rest/wlanconf/created-wifi" {
                    assert_eq!(body.as_object().unwrap().len(),2);
                    assert_eq!(body["is_guest"],body["enabled"]);
                    if body["enabled"]==true {
                        assert_eq!(state.settings["portal_enabled"],true,"portal must be verified before Wi-Fi enables");
                        assert_eq!(state.settings["redirect_to_https"],false,"reviewed HTTP welcome entry must be verified before Wi-Fi enables");
                        assert_eq!(state.settings["redirect_https"],false,"HTTPS interception must also be off before enabling Wi-Fi");
                        assert_eq!(state.settings["allowed_subnet_1"],"10.77.0.53/32","pre-login access must be applied first");
                    }
                    for (k,v) in body.as_object().unwrap(){state.wifi[0][k]=v.clone();}
                }else if path=="/proxy/network/api/s/default/rest/setting/guest_access" {
                    for (k,v) in body.as_object().unwrap(){state.settings[k]=v.clone();}
                }else{panic!("unexpected activation PUT");}
                return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
            }
            assert_eq!(request.method(),axum::http::Method::GET);
            let state=controller.lock().unwrap();
            let data=match path.as_str() {
                "/proxy/network/api/s/default/stat/sysinfo"=>json!([{"version":"10.5-test"}]),
                "/proxy/network/status"=>return axum::Json(json!({"meta":{"rc":"ok","server_version":"10.5-test"},"data":[]})).into_response(),
                "/proxy/network/api/s/default/rest/networkconf"=>json!(state.networks),
                "/proxy/network/api/s/default/rest/wlanconf"=>json!(state.wifi),
                "/proxy/network/api/s/default/get/setting"=>json!(state.reserved),
                "/proxy/network/api/s/default/rest/setting/guest_access"=>json!([state.settings]),
                "/proxy/network/api/s/default/rest/wlanconf/created-wifi"=>json!(state.wifi.iter().filter(|w|w["_id"]=="created-wifi").map(|w| {
                    let mut detail=w.clone();
                    detail["broadcasting_aps"]=if w["enabled"]==true {json!(["aps"])}else{json!([])};
                    detail
                }).collect::<Vec<_>>()),
                "/proxy/network/api/s/default/list/usergroup"=>json!([{"_id":"users","name":"Users"}]),
                "/proxy/network/api/s/default/list/wlangroup"=>json!([{"_id":"000000000000000000000001","name":"Wi-Fi"}]),
                "/proxy/network/v2/api/site/default/apgroups"=>return axum::Json(json!([{"_id":"aps","name":"Access points"}])).into_response(),
                _=>panic!("unexpected creation read"),
            };
            axum::Json(json!({"meta":{"rc":"ok"},"data":data})).into_response()
        }
    });
    let (base, ca, _owned) = spawn_router(router).await;
    let root = base.trim_end_matches("/proxy/network/integration");
    let client = SessionClient::new(
        SessionConfig::new(
            root,
            "parent".into(),
            "test-password".into(),
            vec!["default".into()],
            true,
        )
        .unwrap()
        .with_trusted_ca_pem(ca),
    )
    .unwrap();
    let inventory = client.provisioning_inventory("default").await.unwrap();
    let draft = ProvisioningDraft {
        network: NetworkSelection::New {
            settings: NetworkDraft {
                name: "Family".into(),
                gateway_cidr: "10.54.0.1/24".into(),
                vlan_id: 54,
                dhcp_start: "10.54.0.20".parse().unwrap(),
                dhcp_end: "10.54.0.240".parse().unwrap(),
            },
        },
        wifi: WifiDraft {
            name: "Family Wi-Fi".into(),
            user_group_id: "users".into(),
            wlan_group_id: "000000000000000000000001".into(),
            ap_group_ids: vec!["aps".into()],
        },
    };
    let identity = ControllerIdentity {
        authority: client.authority(),
        site_id: "default".into(),
        application_version: Some("10.5-test".into()),
        api_doc_version: CONTRACT.into(),
    };
    let plan = CreationPlan::new(
        identity.clone(),
        draft,
        "10.77.0.53".parse().unwrap(),
        &inventory,
        chrono::Utc::now(),
    )
    .unwrap();
    client
        .verify_unacknowledged_network_absent(&plan)
        .await
        .unwrap();
    state.lock().unwrap().reserved = vec![json!({"key":"teleport","subnet_cidr":"10.54.0.0/24"})];
    assert!(
        matches!(client.prepare_network_creation(&plan,chrono::Utc::now()).await,Err(Error::Conflict(field)) if field=="router service subnet")
    );
    client
        .verify_unacknowledged_network_absent(&plan)
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().posts,
        0,
        "fresh reservations must reject creation without blocking absence recovery"
    );
    state.lock().unwrap().reserved = vec![json!({"key":"teleport","subnet_cidr":"192.168.2.0/24"})];
    let expired_lease = client
        .prepare_network_creation(&plan, chrono::Utc::now())
        .await
        .unwrap()
        .expires_no_later_than(chrono::Utc::now() - chrono::Duration::seconds(1));
    assert!(matches!(
        client.send_creation_once(expired_lease).await,
        Err(Error::PlanExpired)
    ));
    state.lock().unwrap().reject_network = true;
    let rejected = client
        .prepare_network_creation(&plan, chrono::Utc::now())
        .await
        .unwrap();
    let error = client.send_creation_once(rejected).await.unwrap_err();
    assert_eq!(
        error,
        Error::CreationRejected {
            status: 400,
            reason: "invalid_value",
            diagnostic_code: Some("api.err.InvalidValue".into())
        }
    );
    assert!(!format!("{error:?}").contains("never-return-controller-secrets"));
    {
        let mut state = state.lock().unwrap();
        assert_eq!(state.posts, 1, "a rejected write must not retry");
        assert!(state.networks.is_empty());
        state.reject_network = false;
        state.posts = 0; // Begin the existing successful-creation phase.
    }
    assert_eq!(
        state.lock().unwrap().posts,
        0,
        "an expired durable lease must not send a CREATE"
    );
    let prepared = client
        .prepare_network_creation(&plan, chrono::Utc::now())
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().posts,
        0,
        "preflight cannot create resources"
    );
    let network = client
        .send_creation_once(prepared)
        .await
        .unwrap()
        .resource_id
        .unwrap();
    assert!(
        client
            .verify_unacknowledged_network_absent(&plan)
            .await
            .is_err(),
        "an existing resource must never be adopted or cleared by a lost-ID check"
    );
    assert_eq!(network, "created-lan");
    let network_hash = client
        .verify_created_network(&plan, &network)
        .await
        .unwrap();
    assert_eq!(network_hash.len(), 64);
    state.lock().unwrap().networks[0]["dhcpdv6_enabled"] = json!(true);
    assert!(matches!(
        client.verify_created_network(&plan, &network).await,
        Err(Error::StalePlan)
    ));
    state.lock().unwrap().networks[0]
        .as_object_mut()
        .unwrap()
        .remove("dhcpdv6_enabled");
    let key = secrecy::SecretString::from("generated-test-only-key-0123456789");
    assert!(!serde_json::to_string(&plan)
        .unwrap()
        .contains("generated-test-only-key"));
    state.lock().unwrap().networks[0]["domain_name"] = json!("changed-after-review");
    assert!(matches!(
        client
            .prepare_wifi_creation(
                &plan,
                &network,
                &key,
                Some(&network_hash),
                chrono::Utc::now()
            )
            .await,
        Err(Error::StalePlan)
    ));
    state.lock().unwrap().networks[0]
        .as_object_mut()
        .unwrap()
        .remove("domain_name");
    let prepared = client
        .prepare_wifi_creation(
            &plan,
            &network,
            &key,
            Some(&network_hash),
            chrono::Utc::now(),
        )
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().posts, 1);
    let wifi = client
        .send_creation_once(prepared)
        .await
        .unwrap()
        .resource_id
        .unwrap();
    let wifi_hash = client
        .verify_created_wifi(&plan, &wifi, &network, &key)
        .await
        .unwrap();
    assert_eq!(wifi_hash.len(), 64);
    state.lock().unwrap().wifi[0]["wlangroup_id"] = json!("different-wlan-group");
    assert!(matches!(
        client
            .verify_created_wifi(&plan, &wifi, &network, &key)
            .await,
        Err(Error::StalePlan)
    ));
    state.lock().unwrap().wifi[0]
        .as_object_mut()
        .unwrap()
        .remove("wlangroup_id");
    use vantyr_network_unifi::session_portal::{
        self, PortalExecutor, PortalReadiness, PortalTarget,
    };
    let ready = || PortalReadiness {
        local_bootstrap_reachable: true,
        family_signin_ready: true,
        provider_preauthorization_ready: true,
        authority_closure_ready: true,
    };
    let target =
        PortalTarget::new("10.77.0.53".parse().unwrap(), "https://vantyr.example").unwrap();
    let destinations = ["10.77.0.53".parse().unwrap()];
    assert!(
        session_portal::preview_with_preauthorization(
            &client,
            "default",
            &network,
            &wifi,
            &target,
            ready(),
            &destinations,
            chrono::Utc::now()
        )
        .await
        .is_err(),
        "the existing-Wi-Fi path cannot adopt an arbitrary disabled SSID"
    );
    let owned = client
        .prepared_wifi_ownership(
            &plan,
            &network,
            &wifi,
            &key,
            Some(&network_hash),
            &wifi_hash,
        )
        .await
        .unwrap();
    assert!(!owned.enabled());
    assert_eq!(owned.phone_network().wifi_ssids, ["Family Wi-Fi"]);
    state
        .lock()
        .unwrap()
        .settings
        .as_object_mut()
        .unwrap()
        .remove("redirect_https");
    let unknown = session_portal::preview_created_with_preauthorization(
        &client,
        &owned,
        &target,
        ready(),
        &destinations,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(
        unknown.disposition,
        vantyr_network_unifi::PlanDisposition::NeedsManual,
        "a missing interception capability must not be assumed disabled"
    );
    state.lock().unwrap().settings["redirect_https"] = json!(false);
    let clear = session_portal::preview_created_with_preauthorization(
        &client,
        &owned,
        &target,
        ready(),
        &destinations,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(
        clear.disposition,
        vantyr_network_unifi::PlanDisposition::Ready
    );
    assert!(clear.changes[0].proposed.get("redirect_to_https").is_none());
    assert!(
        clear.changes[0].proposed.get("redirect_https").is_none(),
        "working entry settings must not acquire unnecessary changes"
    );
    state.lock().unwrap().settings["redirect_https"] = json!(true);
    assert!(
        matches!(
            PortalExecutor::new(&client)
                .apply(&clear, chrono::Utc::now())
                .await,
            Err(Error::StalePlan)
        ),
        "interception enabled after review must invalidate the plan before writing"
    );
    assert!(state.lock().unwrap().patches.is_empty());
    let intercept_only = session_portal::preview_created_with_preauthorization(
        &client,
        &owned,
        &target,
        ready(),
        &destinations,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(
        intercept_only.disposition,
        vantyr_network_unifi::PlanDisposition::Ready
    );
    assert!(intercept_only.changes[0]
        .proposed
        .get("redirect_to_https")
        .is_none());
    assert_eq!(
        intercept_only.changes[0].proposed["redirect_https"], false,
        "redirect_to_https=false must not conceal redirect_https=true"
    );
    assert!(
        state.lock().unwrap().patches.is_empty(),
        "previews must not write"
    );
    state.lock().unwrap().settings["redirect_to_https"] = json!(true);
    state.lock().unwrap().settings["redirect_https"] = json!(true);
    let activation = session_portal::preview_created_with_preauthorization(
        &client,
        &owned,
        &target,
        ready(),
        &destinations,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(
        activation.identity.api_doc_version,
        session_portal::CREATED_CONTRACT
    );
    assert_eq!(activation.changes[1].proposed["enabled"], true);
    assert_eq!(activation.changes[0].proposed["redirect_to_https"], false);
    assert_eq!(activation.changes[0].proposed["redirect_https"], false);
    assert!(
        matches!(&activation.changes[0].before,vantyr_network_unifi::BeforeValue::Present(v) if v["redirect_to_https"]==true)
    );
    assert!(!serde_json::to_string(&activation)
        .unwrap()
        .contains("generated-test-only-key"));
    let executor = PortalExecutor::new(&client);
    assert_eq!(
        executor
            .apply(&activation, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        vantyr_network_unifi::RemoteState::AppliedAndVerified
    );
    {
        let state = state.lock().unwrap();
        assert_eq!(state.patches.len(), 3);
        assert_eq!(state.patches[0].1.as_object().unwrap().len(), 32);
        assert_eq!(state.patches[2].1["enabled"], true);
    }
    let active = client
        .prepared_wifi_ownership(
            &plan,
            &network,
            &wifi,
            &key,
            Some(&network_hash),
            &wifi_hash,
        )
        .await
        .unwrap();
    assert!(active.enabled());
    assert!(session_portal::matches_prepared_wifi(&activation, &active));
    assert!(
        session_portal::preview_created_with_preauthorization(
            &client,
            &active,
            &target,
            ready(),
            &destinations,
            chrono::Utc::now()
        )
        .await
        .is_err(),
        "an active SSID cannot silently become a new rollback baseline"
    );
    state.lock().unwrap().wifi[0]["client_isolation"] = json!(true);
    assert!(client
        .prepared_wifi_ownership(
            &plan,
            &network,
            &wifi,
            &key,
            Some(&network_hash),
            &wifi_hash
        )
        .await
        .is_err());
    assert!(executor
        .verify(&activation, chrono::Utc::now())
        .await
        .is_err());
    state.lock().unwrap().wifi[0]
        .as_object_mut()
        .unwrap()
        .remove("client_isolation");
    assert_eq!(
        executor
            .rollback(&activation, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        vantyr_network_unifi::RemoteState::RestoredAndVerified
    );
    {
        let state = state.lock().unwrap();
        assert_eq!(state.patches.len(), 6);
        assert_eq!(
            state.patches[3].1["enabled"], false,
            "recovery must disable the owned Wi-Fi first"
        );
        assert_eq!(
            state.settings["redirect_to_https"], true,
            "rollback restores HTTPS redirection"
        );
        assert_eq!(
            state.settings["redirect_https"], true,
            "rollback restores HTTPS interception separately"
        );
        assert_eq!(
            state.wifi[0]["x_passphrase"],
            "generated-test-only-key-0123456789"
        );
    }
    assert!(client
        .prepare_network_creation(&plan, chrono::Utc::now())
        .await
        .is_err());
    let mut tampered = plan.clone();
    tampered.draft.wifi.name = "Different".into();
    assert!(client
        .prepare_wifi_creation(
            &tampered,
            &network,
            &key,
            Some(&network_hash),
            chrono::Utc::now()
        )
        .await
        .is_err());
    assert_eq!(state.lock().unwrap().posts, 2);
    let inventory = client.provisioning_inventory("default").await.unwrap();
    let mut draft = plan.draft.clone();
    draft.network = NetworkSelection::Existing {
        network_id: network.clone(),
    };
    draft.wifi.name = "Lost reply".into();
    let plan = CreationPlan::new(
        identity,
        draft,
        "10.77.0.53".parse().unwrap(),
        &inventory,
        chrono::Utc::now(),
    )
    .unwrap();
    state.lock().unwrap().omit_id = true;
    let prepared = client
        .prepare_wifi_creation(&plan, &network, &key, None, chrono::Utc::now())
        .await
        .unwrap();
    let ack = client.send_creation_once(prepared).await.unwrap();
    assert!(
        ack.resource_id.is_none(),
        "missing returned ID must remain uncertain"
    );
    assert_eq!(
        state.lock().unwrap().posts,
        3,
        "no automatic retry after an ambiguous acknowledgement"
    );
    let present = client
        .creation_resource_presence(&plan, Some(&network), Some(&wifi))
        .await
        .unwrap();
    assert!(present.network && present.wifi);
    state.lock().unwrap().wifi[0]["_id"] = json!("another-wifi-with-the-same-name");
    let present = client
        .creation_resource_presence(&plan, Some(&network), Some(&wifi))
        .await
        .unwrap();
    assert!(
        present.network && !present.wifi,
        "a matching name must never replace a journaled ID"
    );
    state.lock().unwrap().wifi[0]
        .as_object_mut()
        .unwrap()
        .remove("_id");
    assert!(
        matches!(
            client
                .creation_resource_presence(&plan, Some(&network), Some(&wifi))
                .await,
            Err(Error::Malformed(_))
        ),
        "malformed inventory cannot prove resource absence"
    );
}

fn test_cert(san: &str) -> TestCert {
    let mut ca_params = CertificateParams::new(vec![san.to_owned()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let mut leaf_params = CertificateParams::new(vec![san.to_owned()]).unwrap();
    leaf_params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    let leaf_key = KeyPair::generate().unwrap();
    let issuer = Issuer::from_params(&ca_params, &ca_key);
    let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();

    TestCert {
        ca_pem: ca_cert.pem(),
        cert_der: leaf.der().as_ref().to_vec(),
        key_der: leaf_key.serialize_der(),
    }
}

struct TlsListener {
    inner: TcpListener,
    acceptor: TlsAcceptor,
}

impl Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, addr) = self.inner.accept().await.expect("tcp accept");
            if let Ok(tls) = self.acceptor.accept(stream).await {
                return (tls, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

struct OwnedServer(tokio::task::JoinHandle<()>);
impl Drop for OwnedServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn spawn_router_with_cert(router: Router, san: &str) -> (String, String, OwnedServer) {
    let cert = test_cert(san);
    let ca_pem = cert.ca_pem.clone();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server_config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.cert_der)],
            PrivateKeyDer::try_from(cert.key_der).unwrap(),
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let tls = TlsListener {
        inner: listener,
        acceptor: TlsAcceptor::from(Arc::new(server_config)),
    };
    let task = tokio::spawn(async move {
        axum::serve(tls, router).await.expect("serve");
    });
    (
        format!("https://localhost:{}{}", address.port(), LOCAL_BASE_PATH),
        ca_pem,
        OwnedServer(task),
    )
}

async fn spawn_router(router: Router) -> (String, String, OwnedServer) {
    spawn_router_with_cert(router, "localhost").await
}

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

#[tokio::test]
async fn unsupported_and_malformed_update_shapes_fail_before_io() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let router = Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async { StatusCode::OK.into_response() }
    });
    let (base, ca, _server) = spawn_router(router).await;
    let config = test_config(&base, &ca);
    let _transport = HttpTransport::new(&config).unwrap();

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
    assert_eq!(calls.load(Ordering::SeqCst), 0);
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
        spawn_router_with_cert(router.clone(), "other.invalid").await;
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

#[test]
fn unknown_fields_and_malformed_known_optional_values_are_not_round_tripped() {
    let original = gateway_raw();
    let mut unknown = original.clone();
    unknown["customFutureField"] = json!({"unsafe": true});
    assert!(NetworkUpdate::from_observation(&unknown).is_err());
    let mut nested = original.clone();
    nested["ipv4Configuration"]["dhcpConfiguration"]["customFutureField"] = json!(true);
    assert!(NetworkUpdate::from_observation(&nested).is_err());
    let mut wrong_type = original.clone();
    wrong_type["mdnsForwardingEnabled"] = json!({"not": "a boolean"});
    assert!(NetworkUpdate::from_observation(&wrong_type).is_err());
    let mut wrong_family = original;
    wrong_family["deviceId"] = json!("33333333-3333-4333-8333-333333333333");
    assert!(NetworkUpdate::from_observation(&wrong_family).is_err());
}

#[tokio::test]
async fn guest_authorization_and_revocation_use_current_association_and_verified_tls() {
    use axum::routing::get;
    use vantyr_network_unifi::guest::{GuestChange, GuestResult};
    let authorized = Arc::new(Mutex::new(false));
    let reads = Arc::new(AtomicUsize::new(0));
    let actions = Arc::new(Mutex::new(Vec::<Value>::new()));
    let auth_read = authorized.clone();
    let read_count = reads.clone();
    let auth_write = authorized.clone();
    let action_log = actions.clone();
    let router=Router::new()
        .route("/proxy/network/integration/v1/sites/{site}/clients/{client}",get(move |request:Request| {
            let auth=auth_read.clone();let count=read_count.clone(); async move {
                assert_eq!(request.headers()["x-api-key"],"super-secret-key");
                count.fetch_add(1,Ordering::SeqCst);
                axum::Json(json!({"id":NETWORK,"type":"WIRELESS","macAddress":"AA:BB:CC:11:22:33","connectedAt":"2026-11-29T00:00:00Z","uplinkDeviceId":SITE,"access":{"type":"GUEST","authorized":*auth.lock().unwrap()}}))
            }
        }))
        .route("/proxy/network/integration/v1/sites/{site}/clients/{client}/actions",axum::routing::post(move |request:Request| {
            let auth=auth_write.clone();let log=action_log.clone(); async move {
                assert_eq!(request.headers()["x-api-key"],"super-secret-key");
                let body:Value=serde_json::from_slice(&to_bytes(request.into_body(),4096).await.unwrap()).unwrap();
                *auth.lock().unwrap()=body["action"]=="AUTHORIZE_GUEST_ACCESS";
                log.lock().unwrap().push(body.clone());
                axum::Json(body)
            }
        }));
    let (base, ca, _owned) = spawn_router(router).await;
    let transport = HttpTransport::new(&test_config(&base, &ca)).unwrap();
    assert!(matches!(
        transport.guest_client("wrong-site", NETWORK).await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let pending = transport.guest_client(SITE, NETWORK).await.unwrap();
    assert_eq!(pending.mac_address(), "aa:bb:cc:11:22:33");
    assert!(!pending.authorized());
    let other =
        HttpTransport::new(&test_config(&base.replace("localhost", "127.0.0.1"), &ca)).unwrap();
    assert!(matches!(
        other
            .change_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await,
        Err(Error::StalePlan)
    ));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert!(transport
        .change_guest(&pending, GuestChange::Authorize { minutes: 0 })
        .await
        .is_err());
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        transport
            .change_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await
            .unwrap(),
        GuestResult::Verified
    );
    assert_eq!(
        actions.lock().unwrap().as_slice(),
        &[json!({"action":"AUTHORIZE_GUEST_ACCESS","timeLimitMinutes":120})]
    );
    assert!(matches!(
        transport
            .change_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await,
        Err(Error::StalePlan)
    ));
    assert_eq!(actions.lock().unwrap().len(), 1);
    let live = transport.guest_client(SITE, NETWORK).await.unwrap();
    assert_eq!(
        transport
            .change_guest(&live, GuestChange::Revoke)
            .await
            .unwrap(),
        GuestResult::Verified
    );
    assert_eq!(
        actions.lock().unwrap()[1],
        json!({"action":"UNAUTHORIZE_GUEST_ACCESS"})
    );
    assert!(!transport
        .guest_client(SITE, NETWORK)
        .await
        .unwrap()
        .authorized());
}

#[tokio::test]
async fn guest_reassociation_blocks_writes_and_ambiguous_actions_are_not_retried() {
    use axum::routing::get;
    use vantyr_network_unifi::guest::{GuestChange, GuestResult};
    let moved = Arc::new(Mutex::new(false));
    let writes = Arc::new(AtomicUsize::new(0));
    let read_moved = moved.clone();
    let action_count = writes.clone();
    let router=Router::new()
        .route("/proxy/network/integration/v1/sites/{site}/clients/{client}",get(move || {
            let moved=read_moved.clone();async move {
                let at=if *moved.lock().unwrap(){"2026-11-29T00:01:00Z"}else{"2026-11-29T00:00:00Z"};
                axum::Json(json!({"id":NETWORK,"type":"WIRELESS","macAddress":"aa:bb:cc:11:22:33","connectedAt":at,"uplinkDeviceId":SITE,"access":{"type":"GUEST","authorized":false}}))
            }
        }))
        .route("/proxy/network/integration/v1/sites/{site}/clients/{client}/actions",axum::routing::post(move || {
            let writes=action_count.clone();async move {writes.fetch_add(1,Ordering::SeqCst);StatusCode::SERVICE_UNAVAILABLE}
        }));
    let (base, ca, _owned) = spawn_router(router).await;
    let transport = HttpTransport::new(&test_config(&base, &ca)).unwrap();
    let pending = transport.guest_client(SITE, NETWORK).await.unwrap();
    *moved.lock().unwrap() = true;
    assert!(matches!(
        transport
            .change_guest(&pending, GuestChange::Authorize { minutes: 30 })
            .await,
        Err(Error::StalePlan)
    ));
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    let current = transport.guest_client(SITE, NETWORK).await.unwrap();
    assert_eq!(
        transport
            .change_guest(&current, GuestChange::Authorize { minutes: 30 })
            .await
            .unwrap(),
        GuestResult::Uncertain
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn guest_session_binds_wifi_and_network_and_reuses_verified_cookie_login() {
    use axum::http::header;
    use vantyr_network_unifi::{
        guest::{GuestChange, GuestResult},
        session::{SessionClient, SessionConfig},
    };
    #[derive(Default)]
    struct State {
        authorized: bool,
        omit_authorized: bool,
        incomplete_reads: usize,
        station_reads: usize,
        wrong_network: bool,
        reassociated: bool,
        ambiguous: bool,
        writes: Vec<Value>,
        logins: usize,
    }
    let state = Arc::new(Mutex::new(State::default()));
    let controller = state.clone();
    let now = chrono::Utc::now().timestamp();
    let wifi = "33333333-3333-4333-8333-333333333333";
    let router = Router::new().fallback(move |request: Request| {
        let state = controller.clone();
        async move {
            let path = request.uri().path().to_owned();
            if path == "/api/auth/login" {
                let credentials: Value = serde_json::from_slice(
                    &to_bytes(request.into_body(), 4096).await.unwrap(),
                ).unwrap();
                assert_eq!(credentials["username"], "owned-parent");
                assert_eq!(credentials["password"], "owned-controller-secret");
                state.lock().unwrap().logins += 1;
                return (
                    [
                        (header::SET_COOKIE, "TOKEN=owned-session; Secure; HttpOnly; Path=/"),
                        (header::HeaderName::from_static("x-csrf-token"), "owned-csrf"),
                    ],
                    axum::Json(json!({"meta":{"rc":"ok"},"data":[]})),
                ).into_response();
            }
            assert!(request.headers()["cookie"].to_str().unwrap().contains("TOKEN=owned-session"));
            if path.ends_with("/cmd/stamgr") {
                assert_eq!(request.method(), axum::http::Method::POST);
                assert_eq!(request.headers()["x-csrf-token"], "owned-csrf");
                let command: Value = serde_json::from_slice(
                    &to_bytes(request.into_body(), 4096).await.unwrap(),
                ).unwrap();
                let mut state = state.lock().unwrap();
                state.writes.push(command.clone());
                if state.ambiguous {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                state.authorized = command["cmd"] == "authorize-guest";
                return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
            }
            if path.ends_with("/stat/sysinfo") {return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"version":"9.9.9"}]})).into_response();}
            if path.ends_with("/status") {
                return axum::Json(json!({"meta":{"rc":"ok","server_version":"9.9.9"},"data":[]})).into_response();
            }
            let mut state = state.lock().unwrap();
            let data = if path.ends_with("/rest/networkconf") {
                json!([{"_id":NETWORK,"name":"Family","purpose":"corporate","enabled":true,"site_id":"owned-site"}])
            } else if path.ends_with("/rest/wlanconf") {
                json!([{"_id":wifi,"name":"Family Wi-Fi","enabled":true,"is_guest":true,"networkconf_id":NETWORK,"site_id":"owned-site"}])
            } else if path.ends_with("/stat/sta") {
                let mut client = json!({"_id":"owned-client","mac":"AA:BB:CC:11:22:33","ap_mac":"aa:bb:cc:44:55:66","site_id":"owned-site","is_guest":true,"is_wired":false,"network_id":if state.wrong_network {"other-network"} else {NETWORK},"wlanconf_id":wifi,"essid":"Family Wi-Fi","last_seen":now,"latest_assoc_time":now-10+i64::from(state.reassociated),"authorized":state.authorized});
                state.station_reads += 1;
                if state.omit_authorized || state.incomplete_reads > 0 {
                    state.incomplete_reads = state.incomplete_reads.saturating_sub(1);
                    client.as_object_mut().unwrap().remove("authorized");
                }
                json!([client])
            } else if path == "/api/auth/logout" {
                json!([])
            } else {
                return StatusCode::NOT_FOUND.into_response();
            };
            axum::Json(json!({"meta":{"rc":"ok"},"data":data})).into_response()
        }
    });
    let (base, ca, _owned) = spawn_router(router).await;
    let root = base.trim_end_matches(LOCAL_BASE_PATH);
    let make = |base: &str| {
        SessionClient::new(
            SessionConfig::new(
                base,
                "owned-parent".into(),
                "owned-controller-secret".into(),
                vec![SITE.into()],
                true,
            )
            .unwrap()
            .with_trusted_ca_pem(ca.clone()),
        )
        .unwrap()
    };
    let client = make(root);
    assert!(matches!(
        client
            .guest_association("wrong", NETWORK, wifi, "aa:bb:cc:11:22:33")
            .await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert_eq!(state.lock().unwrap().logins, 0);
    state.lock().unwrap().incomplete_reads = 2;
    let pending = client
        .guest_association_when_ready(SITE, NETWORK, wifi, "aa:bb:cc:11:22:33")
        .await
        .unwrap();
    assert!(!pending.authorized());
    assert_eq!(state.lock().unwrap().station_reads, 3);
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(pending.mac_address(), "aa:bb:cc:11:22:33");
    let reviewed = vantyr_network_unifi::session_guest_access::preview(
        &client,
        &pending,
        NETWORK,
        wifi,
        SITE,
        "owned-family-scope".into(),
        chrono::Utc::now(),
        chrono::Utc::now() + chrono::Duration::minutes(5),
    )
    .await
    .unwrap();
    assert_eq!(
        vantyr_network_unifi::session_guest_access::application_scope(&reviewed).unwrap(),
        "owned-family-scope"
    );
    let mut tampered = reviewed.clone();
    tampered.changes[0].proposed["application_scope"] = json!("other-family");
    assert!(vantyr_network_unifi::session_guest_access::application_scope(&tampered).is_err());

    let other = make(&root.replace("localhost", "127.0.0.1"));
    assert!(matches!(
        other
            .change_session_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await,
        Err(Error::StalePlan)
    ));
    assert_eq!(state.lock().unwrap().logins, 1);
    state.lock().unwrap().wrong_network = true;
    assert!(matches!(
        client
            .change_session_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await,
        Err(Error::StalePlan)
    ));
    state.lock().unwrap().wrong_network = false;
    state.lock().unwrap().reassociated = true;
    assert!(matches!(
        client
            .change_session_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await,
        Err(Error::StalePlan)
    ));
    state.lock().unwrap().reassociated = false;
    state.lock().unwrap().omit_authorized = true;
    assert!(client
        .change_session_guest(&pending, GuestChange::Authorize { minutes: 120 })
        .await
        .is_err());
    let before_reads = state.lock().unwrap().station_reads;
    assert!(matches!(
        client
            .guest_association_when_ready(SITE, NETWORK, wifi, "aa:bb:cc:11:22:33")
            .await,
        Err(Error::Unavailable("guest association pending"))
    ));
    assert_eq!(state.lock().unwrap().station_reads - before_reads, 4);
    state.lock().unwrap().omit_authorized = false;
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(
        client
            .change_session_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await
            .unwrap(),
        GuestResult::Verified
    );
    assert_eq!(
        state.lock().unwrap().writes[0],
        json!({"cmd":"authorize-guest","mac":"aa:bb:cc:11:22:33","minutes":120})
    );
    assert!(matches!(
        client
            .change_session_guest(&pending, GuestChange::Authorize { minutes: 120 })
            .await,
        Err(Error::StalePlan)
    ));
    let live = client
        .guest_association(SITE, NETWORK, wifi, "aa:bb:cc:11:22:33")
        .await
        .unwrap();
    assert_eq!(
        pending.association_fingerprint(),
        live.association_fingerprint()
    );
    assert_eq!(
        client
            .change_session_guest(&live, GuestChange::Revoke)
            .await
            .unwrap(),
        GuestResult::Verified
    );
    assert_eq!(
        state.lock().unwrap().writes[1],
        json!({"cmd":"unauthorize-guest","mac":"aa:bb:cc:11:22:33"})
    );
    let pending = client
        .guest_association(SITE, NETWORK, wifi, "aa:bb:cc:11:22:33")
        .await
        .unwrap();
    state.lock().unwrap().ambiguous = true;
    assert_eq!(
        client
            .change_session_guest(&pending, GuestChange::Authorize { minutes: 30 })
            .await
            .unwrap(),
        GuestResult::Uncertain
    );
    assert_eq!(state.lock().unwrap().writes.len(), 3);
    state.lock().unwrap().ambiguous = false;
    let executor = vantyr_network_unifi::session_guest_access::GuestAccessExecutor::new(&client);
    assert_eq!(
        executor
            .apply(&reviewed, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        vantyr_network_unifi::RemoteState::AppliedAndVerified
    );
    assert_eq!(
        executor
            .apply(&reviewed, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        vantyr_network_unifi::RemoteState::AlreadyApplied
    );
    assert_eq!(
        state.lock().unwrap().writes.len(),
        4,
        "an already applied plan must not send again"
    );
    assert_eq!(
        executor
            .verify(&reviewed, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        vantyr_network_unifi::RemoteState::AlreadyApplied
    );
    assert_eq!(
        executor
            .rollback(&reviewed, chrono::Utc::now() + chrono::Duration::hours(1))
            .await
            .unwrap()
            .state,
        vantyr_network_unifi::RemoteState::RestoredAndVerified
    );
    assert_eq!(state.lock().unwrap().writes.len(), 5);
    state.lock().unwrap().reassociated = true;
    assert!(executor.apply(&reviewed, chrono::Utc::now()).await.is_err());
    assert_eq!(state.lock().unwrap().writes.len(), 5);
    client.logout().await.unwrap();
    assert_eq!(state.lock().unwrap().logins, 1);
}

struct PortalFixture {
    wifi: Value,
    settings: Value,
    other_guest: bool,
    site_ack_only: bool,
    wifi_failure: bool,
    writes: Vec<(String, Value)>,
}
async fn portal_fixture() -> (
    vantyr_network_unifi::session::SessionClient,
    Arc<Mutex<PortalFixture>>,
    OwnedServer,
) {
    use axum::http::header;
    use vantyr_network_unifi::session::{SessionClient, SessionConfig};
    let state = Arc::new(Mutex::new(PortalFixture {
        wifi: json!({"_id":"owned-wifi","site_id":"owned-site","enabled":true,"name":"Family Wi-Fi","networkconf_id":NETWORK,"is_guest":false,"x_passphrase":"owned-wifi-secret","client_isolation":true}),
        settings: json!({"_id":"owned-portal","key":"guest_access","site_id":"owned-site","portal_enabled":false,"auth":"none","custom_ip":"","portal_use_hostname":false,"redirect_to_https":false,"redirect_https":false,"x_password":"owned-payment-secret","theme":"keep"}),
        other_guest: false,
        site_ack_only: false,
        wifi_failure: false,
        writes: vec![],
    }));
    let controller = state.clone();
    let router = Router::new().fallback(move |request: Request| {
        let controller = controller.clone();
        async move {
            let path = request.uri().path().to_owned();
            if path == "/api/auth/login" {
                return (
                    [(header::SET_COOKIE,"TOKEN=portal-session; Secure; HttpOnly; Path=/"),
                     (header::HeaderName::from_static("x-csrf-token"),"portal-csrf")],
                    axum::Json(json!({"meta":{"rc":"ok"},"data":[]})),
                ).into_response();
            }
            assert!(request.headers()["cookie"].to_str().unwrap().contains("TOKEN=portal-session"));
            if request.method() == axum::http::Method::PUT {
                assert_eq!(request.headers()["x-csrf-token"],"portal-csrf");
                let body: Value = serde_json::from_slice(&to_bytes(request.into_body(),4096).await.unwrap()).unwrap();
                let mut state = controller.lock().unwrap();
                state.writes.push((path.clone(),body.clone()));
                let target = if path.ends_with("/rest/wlanconf/owned-wifi") {
                    assert_eq!(body.as_object().unwrap().len(),1);
                    assert!(body["is_guest"].is_boolean());
                    if state.wifi_failure {return StatusCode::SERVICE_UNAVAILABLE.into_response();}
                    &mut state.wifi
                } else if path.ends_with("/rest/setting/guest_access") {
                    if body.get("portal_enabled").is_some(){
                        assert_eq!(body.as_object().unwrap().len(),3);
                        assert!(body.get("auth").is_some() && body.get("custom_ip").is_some());
                    }else{
                        assert_eq!(body.as_object().unwrap().len(),32);
                        for i in 1..=32{assert!(body.get(format!("allowed_subnet_{i}")).is_some_and(Value::is_string));}
                    }
                    if state.site_ack_only {return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();}
                    &mut state.settings
                } else {return StatusCode::NOT_FOUND.into_response();};
                for (key,value) in body.as_object().unwrap() {target[key]=value.clone();}
                return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
            }
            let state = controller.lock().unwrap();
            if path.ends_with("/stat/sysinfo") {return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"version":"10.6.109"}]})).into_response();}
            if path.ends_with("/status") {
                return axum::Json(json!({"meta":{"rc":"ok","server_version":"10.6.109"},"data":[]})).into_response();
            }
            let data = if path.ends_with("/rest/networkconf") {
                json!([{"_id":NETWORK,"site_id":"owned-site","name":"Family","purpose":"corporate","enabled":true}])
            } else if path.ends_with("/rest/wlanconf") {
                let mut rows=vec![state.wifi.clone()];
                if state.other_guest {rows.push(json!({"_id":"other-wifi","enabled":true,"is_guest":true}));}
                json!(rows)
            } else if path.ends_with("/rest/setting/guest_access") {
                json!([state.settings.clone()])
            } else if path == "/api/auth/logout" {json!([])} else {return StatusCode::NOT_FOUND.into_response();};
            axum::Json(json!({"meta":{"rc":"ok"},"data":data})).into_response()
        }
    });
    let (base, ca, owned) = spawn_router(router).await;
    let config = SessionConfig::new(
        base.trim_end_matches(LOCAL_BASE_PATH),
        "owned-parent".into(),
        "owned-password".into(),
        vec![SITE.into()],
        true,
    )
    .unwrap()
    .with_trusted_ca_pem(ca);
    (SessionClient::new(config).unwrap(), state, owned)
}
fn portal_readiness(ready: bool) -> vantyr_network_unifi::session_portal::PortalReadiness {
    vantyr_network_unifi::session_portal::PortalReadiness {
        local_bootstrap_reachable: ready,
        family_signin_ready: ready,
        provider_preauthorization_ready: ready,
        authority_closure_ready: ready,
    }
}
#[tokio::test]
async fn portal_preview_apply_and_guarded_recovery_preserve_wifi_and_site_secrets() {
    use vantyr_network_unifi::{
        session_portal::{self, PortalExecutor, PortalTarget},
        PlanDisposition, RemoteState,
    };
    let (client, state, _owned) = portal_fixture().await;
    let choices = client.portal_wifi(SITE, NETWORK).await.unwrap();
    assert_eq!(
        serde_json::to_value(choices).unwrap(),
        json!([{"id":"owned-wifi","label":"Family Wi-Fi","guest":false}])
    );
    let addresses = vec![
        "192.168.50.2".parse().unwrap(),
        "203.0.113.9".parse().unwrap(),
    ];
    assert!(!client
        .portal_preauthorization_covers(SITE, &addresses)
        .await
        .unwrap());
    {
        let mut fixture = state.lock().unwrap();
        fixture.settings["allowed_subnet_1"] = json!("192.168.50.2/32");
        fixture.settings["allowed_subnet_2"] = json!("203.0.113.9/32");
    }
    assert!(client
        .portal_preauthorization_covers(SITE, &addresses)
        .await
        .unwrap());
    assert!(!client
        .portal_preauthorization_covers(SITE, &["2001:db8::1".parse().unwrap()])
        .await
        .unwrap());
    let target = PortalTarget::new(
        "192.168.50.2".parse().unwrap(),
        "https://family.example.test",
    )
    .unwrap();
    let blocked = session_portal::preview(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        portal_readiness(false),
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(blocked.disposition, PlanDisposition::NeedsManual);
    assert!(PortalExecutor::new(&client)
        .apply(&blocked, chrono::Utc::now())
        .await
        .is_err());
    assert!(state.lock().unwrap().writes.is_empty());
    state.lock().unwrap().other_guest = true;
    let shared = session_portal::preview(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        portal_readiness(true),
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(shared.disposition, PlanDisposition::NeedsManual);
    state.lock().unwrap().other_guest = false;
    let plan = session_portal::preview(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        portal_readiness(true),
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    let plan = session_portal::bind_scope_revision(plan, 1).unwrap();
    assert!(session_portal::scope_matches(&plan, 1));
    assert!(!session_portal::scope_matches(&plan, 2));
    assert!(session_portal::target_matches(&plan, &target));
    let changed_origin = PortalTarget::new(
        "192.168.50.2".parse().unwrap(),
        "https://other.example.test",
    )
    .unwrap();
    assert!(!session_portal::target_matches(&plan, &changed_origin));
    let encoded = serde_json::to_string(&plan).unwrap();
    assert!(!encoded.contains("owned-wifi-secret") && !encoded.contains("owned-payment-secret"));
    assert!(!encoded.contains("x_passphrase") && !encoded.contains("x_password"));
    let executor = PortalExecutor::new(&client);
    state.lock().unwrap().other_guest = true;
    assert!(matches!(
        executor.apply(&plan, chrono::Utc::now()).await,
        Err(Error::Conflict(_))
    ));
    assert!(state.lock().unwrap().writes.is_empty());
    state.lock().unwrap().other_guest = false;
    assert_eq!(
        executor
            .apply(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::AppliedAndVerified
    );
    {
        let mut state = state.lock().unwrap();
        assert!(state.writes[0].0.ends_with("/rest/setting/guest_access"));
        assert!(state.writes[1].0.ends_with("/rest/wlanconf/owned-wifi"));
        assert_eq!(state.wifi["x_passphrase"], "owned-wifi-secret");
        assert_eq!(state.wifi["client_isolation"], true);
        assert_eq!(state.settings["x_password"], "owned-payment-secret");
        state.settings["theme"] = json!("changed-by-operator");
    }
    assert_eq!(
        executor
            .verify(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::AlreadyApplied
    );
    assert_eq!(
        executor
            .rollback(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::RestoredAndVerified
    );
    {
        let state = state.lock().unwrap();
        assert!(state.writes[2].0.ends_with("/rest/wlanconf/owned-wifi"));
        assert!(state.writes[3].0.ends_with("/rest/setting/guest_access"));
        assert_eq!(state.settings["theme"], "changed-by-operator");
        assert_eq!(state.wifi["x_passphrase"], "owned-wifi-secret");
        assert_eq!(state.settings["x_password"], "owned-payment-secret");
    }
    state.lock().unwrap().wifi["name"] = json!("Renamed by operator");
    assert!(matches!(
        executor.apply(&plan, chrono::Utc::now()).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(state.lock().unwrap().writes.len(), 4);
    client.logout().await.unwrap();
}
#[tokio::test]
async fn portal_ack_is_not_application_and_partial_failure_needs_explicit_recovery() {
    use vantyr_network_unifi::{
        session_portal::{self, PortalExecutor, PortalTarget},
        RemoteState,
    };
    let (client, state, _owned) = portal_fixture().await;
    let target = PortalTarget::new(
        "192.168.50.2".parse().unwrap(),
        "https://family.example.test",
    )
    .unwrap();
    let plan = session_portal::preview(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        portal_readiness(true),
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    let executor = PortalExecutor::new(&client);
    state.lock().unwrap().site_ack_only = true;
    assert_eq!(
        executor
            .apply(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::Uncertain
    );
    assert_eq!(state.lock().unwrap().writes.len(), 1);
    assert_eq!(state.lock().unwrap().wifi["is_guest"], false);
    state.lock().unwrap().site_ack_only = false;
    state.lock().unwrap().wifi_failure = true;
    assert_eq!(
        executor
            .apply(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::Uncertain
    );
    assert_eq!(state.lock().unwrap().writes.len(), 3);
    assert_eq!(state.lock().unwrap().settings["auth"], "custom");
    state.lock().unwrap().wifi_failure = false;
    assert_eq!(
        executor
            .rollback(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::RestoredAndVerified
    );
    assert_eq!(state.lock().unwrap().writes.len(), 4);
    assert_eq!(state.lock().unwrap().settings["auth"], "none");
    client.logout().await.unwrap();
}

#[tokio::test]
async fn portal_prelogin_access_is_reviewed_ordered_and_restored_without_touching_secrets() {
    use vantyr_network_unifi::{
        session_portal::{self, PortalExecutor, PortalTarget},
        PlanDisposition, RemoteState,
    };
    let (client, state, _owned) = portal_fixture().await;
    state.lock().unwrap().settings["allowed_subnet_1"] = json!("192.168.50.0/24");
    let target = PortalTarget::new(
        "192.168.50.2".parse().unwrap(),
        "https://family.example.test",
    )
    .unwrap();
    let addresses = [
        "192.168.50.2".parse().unwrap(),
        "203.0.113.24".parse().unwrap(),
    ];
    let mut ready = portal_readiness(true);
    ready.provider_preauthorization_ready = false;
    let plan = session_portal::preview_with_preauthorization(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        ready,
        &addresses,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    let pins=serde_json::to_string(&json!({"app":"https://family.example.test","identity_provider":"https://signin.example.test","addresses":addresses})).unwrap();
    let plan = session_portal::bind_signin_destinations(plan, pins.clone()).unwrap();
    let plan = session_portal::bind_scope_revision(plan, 7).unwrap();
    assert!(vantyr_network_unifi::plan_integrity_holds(&plan));
    assert!(session_portal::scope_matches(&plan, 7));
    assert!(
        session_portal::bind_signin_destinations(plan.clone(), pins).is_err(),
        "duplicate evidence cannot change a reviewed destination pin"
    );
    assert_eq!(plan.disposition, PlanDisposition::Ready);
    assert_eq!(plan.changes.len(), 3);
    assert_eq!(
        plan.changes[2].proposed["allowed_subnet_1"],
        "192.168.50.0/24"
    );
    assert_eq!(
        plan.changes[2].proposed["allowed_subnet_2"],
        "203.0.113.24/32"
    );
    assert!(session_portal::preauthorization_plan_covers(
        &plan, &addresses
    ));
    assert!(!session_portal::preauthorization_plan_covers(
        &plan,
        &["203.0.113.25".parse().unwrap()]
    ));
    assert!(state.lock().unwrap().writes.is_empty());
    let executor = PortalExecutor::new(&client);
    assert_eq!(
        executor
            .apply(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::AppliedAndVerified
    );
    {
        let s = state.lock().unwrap();
        assert_eq!(s.writes.len(), 3);
        assert!(s.writes[0].1.get("allowed_subnet_2").is_some());
        assert!(s.writes[1].1.get("portal_enabled").is_some());
        assert!(s.writes[2].1.get("is_guest").is_some());
        assert_eq!(s.settings["x_password"], "owned-payment-secret");
        assert_eq!(s.wifi["x_passphrase"], "owned-wifi-secret");
    }
    // A changed owned slot is not silently overwritten, even during restore.
    state.lock().unwrap().settings["allowed_subnet_2"] = json!("203.0.113.25/32");
    assert!(matches!(
        executor.rollback(&plan, chrono::Utc::now()).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(state.lock().unwrap().writes.len(), 3);
    state.lock().unwrap().settings["allowed_subnet_2"] = json!("203.0.113.24/32");
    assert_eq!(
        executor
            .rollback(&plan, chrono::Utc::now())
            .await
            .unwrap()
            .state,
        RemoteState::RestoredAndVerified
    );
    let s = state.lock().unwrap();
    assert_eq!(s.writes.len(), 6);
    assert!(s.writes[3].1.get("is_guest").is_some());
    assert!(s.writes[4].1.get("portal_enabled").is_some());
    assert!(s.writes[5].1.get("allowed_subnet_2").is_some());
    assert_eq!(s.settings["allowed_subnet_1"], "192.168.50.0/24");
    assert_eq!(s.settings["allowed_subnet_2"], "");
}
#[tokio::test]
async fn portal_prelogin_ipv6_full_slots_and_other_guest_wifi_remain_manual() {
    use vantyr_network_unifi::{
        session_portal::{self, PortalTarget},
        PlanDisposition,
    };
    let (client, state, _owned) = portal_fixture().await;
    let target = PortalTarget::new(
        "192.168.50.2".parse().unwrap(),
        "https://family.example.test",
    )
    .unwrap();
    let ipv6 = ["2001:db8::1".parse().unwrap()];
    let p = session_portal::preview_with_preauthorization(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        portal_readiness(true),
        &ipv6,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(p.disposition, PlanDisposition::NeedsManual);
    {
        let mut s = state.lock().unwrap();
        for i in 1..=32 {
            s.settings[format!("allowed_subnet_{i}")] = json!(format!("10.0.0.{i}/32"));
        }
    }
    let addresses = ["203.0.113.24".parse().unwrap()];
    let p = session_portal::preview_with_preauthorization(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        portal_readiness(true),
        &addresses,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(p.disposition, PlanDisposition::NeedsManual);
    {
        let mut s = state.lock().unwrap();
        s.settings["allowed_subnet_32"] = json!("");
        s.other_guest = true;
    }
    let p = session_portal::preview_with_preauthorization(
        &client,
        SITE,
        NETWORK,
        "owned-wifi",
        &target,
        portal_readiness(true),
        &addresses,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(p.disposition, PlanDisposition::NeedsManual);
    assert!(state.lock().unwrap().writes.is_empty());
}

#[tokio::test]
async fn firewall_inventory_checks_modern_rules_and_does_not_downgrade_denied_reads() {
    use vantyr_network_unifi::{
        session::{SessionClient, SessionConfig},
        session_firewall::{Access, Protocol, ServiceFlow},
    };
    let mode = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let fixture_mode = mode.clone();
    let fixture_calls = calls.clone();
    let router=Router::new().fallback(move |request:Request| {
        let mode=fixture_mode.clone();let calls=fixture_calls.clone();
        async move {
            let path=request.uri().path().to_owned();calls.lock().unwrap().push(path.clone());
            if path=="/api/auth/login" {
                return ([("set-cookie","TOKEN=firewall-session; Secure; HttpOnly; Path=/"),
                    ("x-csrf-token","firewall-csrf")],axum::Json(json!({}))).into_response();
            }
            assert_eq!(request.method(),axum::http::Method::GET,"discovery must not mutate");
            assert!(request.headers()["cookie"].to_str().unwrap().contains("TOKEN=firewall-session"));
            assert_eq!(request.headers()["x-csrf-token"],"firewall-csrf");
            match path.as_str() {
                "/proxy/network/api/s/default/rest/networkconf"=>axum::Json(json!({"meta":{"rc":"ok"},"data":[
                    {"_id":"children","purpose":"corporate","enabled":true,"ip_subnet":"10.120.3.1/24"},
                    {"_id":"servers","purpose":"corporate","enabled":true,"ip_subnet":"10.120.4.1/24"}
                ]})).into_response(),
                "/proxy/network/api/s/default/rest/firewallrule"|"/proxy/network/api/s/default/rest/firewallgroup"=>
                    axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response(),
                "/proxy/network/v2/api/site/default/firewall-policies"=> {
                    if mode.load(Ordering::SeqCst)==1 {return (StatusCode::FORBIDDEN,"private controller error").into_response();}
                    if mode.load(Ordering::SeqCst)==2 {return (StatusCode::NOT_FOUND,"Not Found").into_response();}
                    axum::Json(json!([{"_id":"isolation","enabled":true,"action":"BLOCK","index":10000,
                        "protocol":"all","ip_version":"BOTH","connection_state_type":"ALL",
                        "source":{"zone_id":"internal","matching_target":"ANY","port_matching_type":"ANY"},
                        "destination":{"zone_id":"internal","matching_target":"ANY","port_matching_type":"ANY"}}])).into_response()
                },
                "/proxy/network/v2/api/site/default/firewall/zone"=> {
                    if mode.load(Ordering::SeqCst)==2 {return (StatusCode::NOT_FOUND,"Not Found").into_response();}
                    axum::Json(json!([{"_id":"internal","zone_key":"internal","network_ids":["children","servers"]}])).into_response()
                },
                _=>panic!("unexpected firewall discovery path"),
            }
        }
    });
    let (base, ca, _owned) = spawn_router(router).await;
    let root = base.trim_end_matches("/proxy/network/integration");
    let client = SessionClient::new(
        SessionConfig::new(
            root,
            "parent".into(),
            "test-only-password".into(),
            vec!["default".into()],
            true,
        )
        .unwrap()
        .with_trusted_ca_pem(ca),
    )
    .unwrap();
    assert!(matches!(
        client.firewall_inventory("another-site").await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert!(calls.lock().unwrap().is_empty());
    let flow = ServiceFlow {
        address: "10.120.4.22".parse().unwrap(),
        protocol: Protocol::Tcp,
        port: 53,
    };
    let inv = client.firewall_inventory("default").await.unwrap();
    assert_eq!(
        inv.assess("children", &[flow.clone()]).unwrap()[0].access,
        Access::BlockedByPolicy,
        "empty legacy rules must not conceal zone-based isolation"
    );
    assert!(calls
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.ends_with("/firewall/zone")));
    mode.store(1, Ordering::SeqCst);
    assert!(
        matches!(
            client.firewall_inventory("default").await,
            Err(Error::AuthDenied)
        ),
        "forbidden modern reads must never turn into legacy/no-firewall success"
    );
    mode.store(2, Ordering::SeqCst);
    let legacy = client.firewall_inventory("default").await.unwrap();
    assert_eq!(
        legacy.assess("children", &[flow]).unwrap()[0].access,
        Access::Unknown,
        "missing engine/default-policy evidence needs a client check, not an assumed allow"
    );
}

// Firewall writes reuse the same verified TLS fixture as network/Wi-Fi setup.
struct FirewallChangesFixture {
    policies: Vec<Value>,
    creates: usize,
    orders: usize,
    deletes: usize,
    lose_create_ack: bool,
    lose_order_ack: bool,
    lose_delete_ack: bool,
}
struct FirewallCheckpoints {
    saved: Arc<Mutex<Vec<vantyr_network_unifi::session_firewall_execute::FirewallJournal>>>,
    now: chrono::DateTime<chrono::Utc>,
    deny: bool,
}
#[async_trait::async_trait]
impl vantyr_network_unifi::session_firewall_execute::FirewallCheckpoint for FirewallCheckpoints {
    async fn save(
        &self,
        journal: &vantyr_network_unifi::session_firewall_execute::FirewallJournal,
    ) -> Result<chrono::DateTime<chrono::Utc>, Error> {
        if self.deny {
            return Err(Error::AuthDenied);
        }
        self.saved.lock().unwrap().push(journal.clone());
        Ok(self.now)
    }
}
fn firewall_policy(id: &str, index: i64, action: &str, predefined: bool) -> Value {
    json!({"_id":id,"index":index,"action":action,"predefined":predefined,"enabled":true,
        "protocol":"all","ip_version":"IPV4","connection_state_type":"ALL","connection_states":[],
        "source":{"zone_id":"lan-zone","matching_target":"ANY","port_matching_type":"ANY"},
        "destination":{"zone_id":"lan-zone","matching_target":"ANY","port_matching_type":"ANY"}})
}
async fn firewall_changes_fixture() -> (
    vantyr_network_unifi::session::SessionClient,
    Arc<Mutex<FirewallChangesFixture>>,
    FirewallCheckpoints,
    OwnedServer,
) {
    let state = Arc::new(Mutex::new(FirewallChangesFixture {
        policies: vec![
            firewall_policy("first-existing", 10, "BLOCK", false),
            firewall_policy("default-existing", 2147483647, "ALLOW", true),
        ],
        creates: 0,
        orders: 0,
        deletes: 0,
        lose_create_ack: false,
        lose_order_ack: false,
        lose_delete_ack: false,
    }));
    let saved = Arc::new(Mutex::new(Vec::<
        vantyr_network_unifi::session_firewall_execute::FirewallJournal,
    >::new()));
    let fixture_state = state.clone();
    let fixture_saved = saved.clone();
    let router=Router::new().fallback(move |request:Request| {
        let state=fixture_state.clone();let saved=fixture_saved.clone();
        async move {
            let path=request.uri().path().to_owned();let method=request.method().clone();
            if path=="/api/auth/login" {
                assert_eq!(method,axum::http::Method::POST);
                return ([("set-cookie","TOKEN=firewall-write; Secure; HttpOnly; Path=/"),
                    ("x-csrf-token","firewall-write-csrf")],axum::Json(json!({}))).into_response();
            }
            assert!(request.headers()["cookie"].to_str().unwrap().contains("TOKEN=firewall-write"));
            assert_eq!(request.headers()["x-csrf-token"],"firewall-write-csrf");
            if method==axum::http::Method::GET {
                let data=match path.as_str() {
                    "/proxy/network/api/s/default/stat/sysinfo"=>json!({"meta":{"rc":"ok"},"data":[{"version":"11-fixture"}]}),
                    "/proxy/network/api/s/default/rest/networkconf"=>json!({"meta":{"rc":"ok"},"data":[
                        {"_id":"kids","purpose":"corporate","enabled":true,"ip_subnet":"10.44.5.1/24"},
                        {"_id":"services","purpose":"corporate","enabled":true,"ip_subnet":"10.44.6.1/24"}]}),
                    "/proxy/network/api/s/default/rest/firewallgroup"|"/proxy/network/api/s/default/rest/firewallrule"=>json!({"meta":{"rc":"ok"},"data":[]}),
                    "/proxy/network/v2/api/site/default/firewall/zone"=>json!([{"_id":"lan-zone","zone_key":"internal","network_ids":["kids","services"]}]),
                    "/proxy/network/v2/api/site/default/firewall-policies"=>json!(state.lock().unwrap().policies),
                    _=>panic!("unexpected firewall fixture read"),
                };
                return axum::Json(data).into_response();
            }
            let bytes=to_bytes(request.into_body(),65536).await.unwrap();
            let body=if bytes.is_empty(){Value::Null}else{serde_json::from_slice::<Value>(&bytes).unwrap()};
            let mut state=state.lock().unwrap();let checkpoints=saved.lock().unwrap();
            let journal=checkpoints.last().expect("durable checkpoint must precede every write");
            if path=="/proxy/network/v2/api/site/default/firewall-policies" {
                assert_eq!(method,axum::http::Method::POST);
                assert!(journal.rules.iter().any(|r|r.create_started&&r.policy_id.is_none()));
                for r in journal.rules.iter().filter(|r|r.policy_id.is_some()) {
                    assert!(r.semantic_fingerprint.is_some(),"prior rule readback must be durable before creating another");
                }
                assert!(body.get("index").is_none(),"controller-assigned indices must not be used for ordering");
                assert_eq!(body["source"]["network_ids"],json!(["kids"]));
                assert_eq!(body["destination"]["ips"],json!(["10.44.6.42"]));
                state.creates+=1;let id=format!("created-{}",state.creates);
                let index=state.policies.iter().filter(|r|r["predefined"]==false).map(|r|r["index"].as_i64().unwrap()).max().unwrap()+1;
                let mut row=body;row["_id"]=json!(id);row["index"]=json!(index);row["predefined"]=json!(false);row["hits"]=json!(0);
                state.policies.push(row.clone());
                if state.lose_create_ack {return (StatusCode::BAD_GATEWAY,axum::Json(json!({"error":"unavailable"}))).into_response();}
                return (StatusCode::CREATED,axum::Json(row)).into_response();
            }
            if path=="/proxy/network/v2/api/site/default/firewall-policies/batch-reorder" {
                assert_eq!(method,axum::http::Method::PUT);
                assert!(journal.orders.iter().any(|o|o.started));
                assert!(journal.rules.iter().all(|r|r.policy_id.is_some()&&r.semantic_fingerprint.is_some()));
                let wanted:Vec<String>=body["before_predefined_ids"].as_array().unwrap().iter().map(|v|v.as_str().unwrap().into()).collect();
                assert!(body["after_predefined_ids"].as_array().unwrap().is_empty());
                let expected:std::collections::BTreeSet<_>=state.policies.iter().filter(|r|r["predefined"]==false).map(|r|r["_id"].as_str().unwrap().to_owned()).collect();
                assert_eq!(expected,wanted.iter().cloned().collect());
                for (i,id) in wanted.iter().enumerate(){state.policies.iter_mut().find(|r|r["_id"]==*id).unwrap()["index"]=json!(10000+i);}
                state.orders+=1;
                if state.lose_order_ack {return (StatusCode::BAD_GATEWAY,axum::Json(json!({"error":"unavailable"}))).into_response();}
                return axum::Json(json!({})).into_response();
            }
            if let Some(id)=path.strip_prefix("/proxy/network/v2/api/site/default/firewall-policies/") {
                assert_eq!(method,axum::http::Method::DELETE);
                assert!(journal.rules.iter().any(|r|r.policy_id.as_deref()==Some(id)&&r.delete_started));
                assert!(id.starts_with("created-"),"recovery must never delete an existing policy");
                state.policies.retain(|r|r["_id"]!=id);state.deletes+=1;
                if state.lose_delete_ack {return (StatusCode::BAD_GATEWAY,axum::Json(json!({"error":"unavailable"}))).into_response();}
                return StatusCode::NO_CONTENT.into_response();
            }
            panic!("unexpected firewall fixture write");
        }
    });
    let (base, ca, owned) = spawn_router(router).await;
    let client = vantyr_network_unifi::session::SessionClient::new(
        vantyr_network_unifi::session::SessionConfig::new(
            base.trim_end_matches("/proxy/network/integration"),
            "parent".into(),
            "fixture-only-password".into(),
            vec!["default".into()],
            true,
        )
        .unwrap()
        .with_trusted_ca_pem(ca),
    )
    .unwrap();
    (
        client,
        state,
        FirewallCheckpoints {
            saved,
            now: chrono::Utc::now(),
            deny: false,
        },
        owned,
    )
}
async fn firewall_review(
    client: &vantyr_network_unifi::session::SessionClient,
    now: chrono::DateTime<chrono::Utc>,
) -> vantyr_network_unifi::session_firewall_execute::FirewallPlan {
    use vantyr_network_unifi::{
        session_firewall::{Protocol, ServiceFlow},
        session_firewall_execute::{FirewallPlan, CONTRACT},
    };
    let inventory = client.firewall_inventory("default").await.unwrap();
    FirewallPlan::new(
        vantyr_network_unifi::ControllerIdentity {
            authority: client.authority(),
            site_id: "default".into(),
            application_version: Some("11-fixture".into()),
            api_doc_version: CONTRACT.into(),
        },
        "kids".into(),
        vec![
            ServiceFlow {
                address: "10.44.6.42".parse().unwrap(),
                protocol: Protocol::Udp,
                port: 53,
            },
            ServiceFlow {
                address: "10.44.6.42".parse().unwrap(),
                protocol: Protocol::Tcp,
                port: 443,
            },
        ],
        &inventory,
        now,
    )
    .unwrap()
}

#[tokio::test]
async fn firewall_apply_orders_exact_exceptions_and_recovery_preserves_existing_rules() {
    use vantyr_network_unifi::session_firewall_execute::{FirewallExecutor, FirewallJournal};
    let (client, state, hook, _owned) = firewall_changes_fixture().await;
    let before = client
        .firewall_inventory("default")
        .await
        .unwrap()
        .fingerprint()
        .unwrap();
    let plan = firewall_review(&client, hook.now).await;
    let mut journal = FirewallJournal::new(&plan);
    let executor = FirewallExecutor::new(&client);
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert!(journal.applied);
    assert_eq!(state.lock().unwrap().creates, 2);
    assert_eq!(state.lock().unwrap().orders, 1);
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().creates,
        2,
        "explicit repeat must not duplicate acknowledged creates"
    );
    assert_eq!(state.lock().unwrap().orders, 1);
    let policies = state.lock().unwrap().policies.clone();
    let deny = policies
        .iter()
        .find(|r| r["_id"] == "first-existing")
        .unwrap()["index"]
        .as_i64()
        .unwrap();
    assert!(policies
        .iter()
        .filter(|r| r["_id"].as_str().unwrap().starts_with("created-"))
        .all(|r| r["index"].as_i64().unwrap() < deny));
    executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert!(journal.recovered);
    assert_eq!(state.lock().unwrap().deletes, 2);
    assert_eq!(
        before,
        client
            .firewall_inventory("default")
            .await
            .unwrap()
            .fingerprint()
            .unwrap()
    );
    executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().deletes, 2);
}
#[tokio::test]
async fn firewall_uncertain_create_is_not_retried_or_adopted_by_name() {
    use vantyr_network_unifi::session_firewall_execute::{FirewallExecutor, FirewallJournal};
    let (client, state, hook, _owned) = firewall_changes_fixture().await;
    let plan = firewall_review(&client, hook.now).await;
    let mut journal = FirewallJournal::new(&plan);
    state.lock().unwrap().lose_create_ack = true;
    let executor = FirewallExecutor::new(&client);
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert!(journal.rules[0].create_started);
    assert!(journal.rules[0].policy_id.is_none());
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert!(executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert_eq!(state.lock().unwrap().creates, 1);
    assert_eq!(state.lock().unwrap().deletes, 0);
}
#[tokio::test]
async fn firewall_lost_order_and_delete_ack_reconcile_reads_without_repeating_writes() {
    use vantyr_network_unifi::session_firewall_execute::{FirewallExecutor, FirewallJournal};
    let (client, state, hook, _owned) = firewall_changes_fixture().await;
    let plan = firewall_review(&client, hook.now).await;
    let mut journal = FirewallJournal::new(&plan);
    state.lock().unwrap().lose_order_ack = true;
    let executor = FirewallExecutor::new(&client);
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert_eq!(state.lock().unwrap().orders, 1);
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().orders, 1);
    state.lock().unwrap().lose_delete_ack = true;
    assert!(executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert_eq!(state.lock().unwrap().deletes, 1);
    state.lock().unwrap().lose_delete_ack = false;
    executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().deletes, 2);
}
#[tokio::test]
async fn firewall_operator_edits_and_expired_or_revoked_authority_block_writes() {
    use vantyr_network_unifi::session_firewall_execute::{FirewallExecutor, FirewallJournal};
    let (client, state, mut hook, _owned) = firewall_changes_fixture().await;
    let plan = firewall_review(&client, hook.now).await;
    let mut journal = FirewallJournal::new(&plan);
    let executor = FirewallExecutor::new(&client);
    assert!(matches!(
        executor
            .apply(
                &plan,
                &mut journal,
                &hook,
                hook.now + chrono::Duration::minutes(6)
            )
            .await,
        Err(Error::PlanExpired)
    ));
    hook.deny = true;
    assert!(matches!(
        executor.apply(&plan, &mut journal, &hook, hook.now).await,
        Err(Error::AuthDenied)
    ));
    assert_eq!(state.lock().unwrap().creates, 0);
    hook.deny = false;
    journal = FirewallJournal::new(&plan);
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    state
        .lock()
        .unwrap()
        .policies
        .iter_mut()
        .find(|r| r["_id"] == "first-existing")
        .unwrap()["enabled"] = json!(false);
    assert!(matches!(
        executor
            .rollback(&plan, &mut journal, &hook, hook.now)
            .await,
        Err(Error::StalePlan)
    ));
    assert_eq!(
        state.lock().unwrap().deletes,
        0,
        "operator edits must not be overwritten by recovery"
    );
}

#[tokio::test]
async fn firewall_recovery_refuses_an_operator_reordering_owned_rules() {
    use vantyr_network_unifi::session_firewall_execute::{FirewallExecutor, FirewallJournal};
    let (client, state, hook, _owned) = firewall_changes_fixture().await;
    let plan = firewall_review(&client, hook.now).await;
    let mut journal = FirewallJournal::new(&plan);
    let executor = FirewallExecutor::new(&client);
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    state
        .lock()
        .unwrap()
        .policies
        .iter_mut()
        .find(|r| r["_id"] == "created-1")
        .unwrap()["index"] = json!(20000);
    assert!(matches!(
        executor
            .rollback(&plan, &mut journal, &hook, hook.now)
            .await,
        Err(Error::StalePlan)
    ));
    assert_eq!(state.lock().unwrap().deletes, 0);
}

#[tokio::test]
async fn enterprise_inventory_is_site_scoped_verified_and_redacts_credentials() {
    use vantyr_network_unifi::session::{SessionClient, SessionConfig};
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = calls.clone();
    let deny = Arc::new(AtomicUsize::new(0));
    let denied = deny.clone();
    let router=Router::new().fallback(move |request:Request|{
        let seen=seen.clone();let denied=denied.clone();
        async move{
            let path=request.uri().path().to_owned();seen.lock().unwrap().push(path.clone());
            if path=="/api/auth/login"{
                assert_eq!(request.method(),axum::http::Method::POST);
                return ([("set-cookie","TOKEN=enterprise; Secure; HttpOnly; Path=/"),("x-csrf-token","enterprise-csrf")],axum::Json(json!({}))).into_response();
            }
            assert_eq!(request.method(),axum::http::Method::GET);
            assert_eq!(request.headers()["cookie"],"TOKEN=enterprise");assert_eq!(request.headers()["x-csrf-token"],"enterprise-csrf");
            let data=match path.as_str(){
                "/proxy/network/api/s/default/rest/wlanconf"=>json!([{"_id":"wifi","name":"Family","enabled":false,"networkconf_id":"home","security":"wpapsk","x_passphrase":"secret-psk","radius_mac_auth_enabled":false,"hotspot2conf_enabled":false,"ap_group_mode":"all"}]),
                "/proxy/network/api/s/default/rest/radiusprofile"=>{
                    if denied.load(Ordering::SeqCst)==1{return StatusCode::FORBIDDEN.into_response();}
                    json!([{"_id":"profile","name":"Other profile","auth_servers":[{"ip":"10.0.0.2","port":1812,"x_secret":"secret-radius"}]}])
                },
                "/proxy/network/api/s/default/stat/device"=>json!([{"_id":"ap","type":"uap","adopted":true,"state":1,"mac":"aa:bb:cc:dd:ee:01","ip":"10.0.0.3","x_ssh_password":"secret-ssh"}]),
                "/proxy/network/v2/api/site/default/apgroups"=>return axum::Json(json!([])).into_response(),
                _=>panic!("unexpected enterprise inventory path"),
            };
            axum::Json(json!({"meta":{"rc":"ok"},"data":data})).into_response()
        }
    });
    let (base, ca, _server) = spawn_router(router).await;
    let config = SessionConfig::new(
        base.strip_suffix(LOCAL_BASE_PATH).unwrap(),
        "parent".into(),
        "private-login".into(),
        vec!["default".into()],
        true,
    )
    .unwrap()
    .with_trusted_ca_pem(ca);
    let client = SessionClient::new(config).unwrap();
    assert!(matches!(
        client.enterprise_inventory("outside").await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert!(calls.lock().unwrap().is_empty());
    let inv = client.enterprise_inventory("default").await.unwrap();
    let candidate = inv.candidate("home", "wifi").unwrap();
    assert_eq!(candidate.access_points[0].id, "ap");
    assert!(candidate.issues.is_empty());
    let public = serde_json::to_string(&(candidate, inv.radius_profiles())).unwrap();
    for secret in ["secret-psk", "secret-radius", "secret-ssh", "private-login"] {
        assert!(!public.contains(secret));
    }
    assert_eq!(calls.lock().unwrap().len(), 5);
    deny.store(1, Ordering::SeqCst);
    assert!(
        matches!(
            client.enterprise_inventory("default").await,
            Err(Error::AuthDenied)
        ),
        "permission denial must not look like empty profiles or permit an automatic replacement"
    );
}

struct EnterpriseFixture {
    wifi: Value,
    profiles: Vec<Value>,
    writes: Vec<String>,
    lose_create: bool,
    lose_wifi: bool,
    lose_delete: bool,
    ignore_security_options: bool,
    reject_create: bool,
}
struct EnterpriseHook {
    now: chrono::DateTime<chrono::Utc>,
    deny: bool,
    saved: Mutex<Vec<vantyr_network_unifi::session_enterprise_execute::EnterpriseJournal>>,
}
#[async_trait::async_trait]
impl vantyr_network_unifi::session_enterprise_execute::EnterpriseCheckpoint for EnterpriseHook {
    async fn save(
        &self,
        j: &vantyr_network_unifi::session_enterprise_execute::EnterpriseJournal,
    ) -> Result<chrono::DateTime<chrono::Utc>, Error> {
        if self.deny {
            return Err(Error::AuthDenied);
        }
        self.saved.lock().unwrap().push(j.clone());
        Ok(self.now)
    }
}
async fn enterprise_changes_fixture() -> (
    vantyr_network_unifi::session::SessionClient,
    Arc<Mutex<EnterpriseFixture>>,
    EnterpriseHook,
    OwnedServer,
) {
    use vantyr_network_unifi::session::{SessionClient, SessionConfig};
    let state = Arc::new(Mutex::new(EnterpriseFixture {
        wifi: json!({"_id":"family-wifi","name":"Family","networkconf_id":"home","enabled":true,
            "security":"wpapsk","wpa_mode":"wpa2","x_passphrase":"old-private-wifi-password",
            "radius_mac_auth_enabled":false,"hotspot2conf_enabled":false,"ap_group_mode":"all",
            "is_guest":true,"unrelated_setting":{"preserve":true}}),
        profiles: vec![],
        writes: vec![],
        lose_create: false,
        lose_wifi: false,
        lose_delete: false,
        ignore_security_options: false,
        reject_create: false,
    }));
    let controller = state.clone();
    let router=Router::new().fallback(move |request:Request|{
        let controller=controller.clone();
        async move {
            let path=request.uri().path().to_owned();let method=request.method().clone();
            if path=="/api/auth/login"{
                return ([("set-cookie","TOKEN=personal-wifi; Secure; HttpOnly; Path=/"),("x-csrf-token","personal-csrf")],axum::Json(json!({}))).into_response();
            }
            assert_eq!(request.headers()["cookie"],"TOKEN=personal-wifi");assert_eq!(request.headers()["x-csrf-token"],"personal-csrf");
            let body=to_bytes(request.into_body(),256*1024).await.unwrap();
            let mut st=controller.lock().unwrap();
            let rows=if method==axum::http::Method::GET {
                match path.as_str(){
                    "/proxy/network/api/s/default/stat/sysinfo"=>json!([{"version":"10.4.1"}]),
                    "/proxy/network/api/s/default/rest/wlanconf"=>json!([st.wifi]),
                    "/proxy/network/api/s/default/rest/radiusprofile"=>json!(st.profiles),
                    "/proxy/network/api/s/default/stat/device"=>json!([{"_id":"ap","type":"uap","adopted":true,"state":1,"mac":"aa:bb:cc:dd:ee:01","ip":"10.81.0.2"}]),
                    "/proxy/network/v2/api/site/default/apgroups"=>return axum::Json(json!([])).into_response(),
                    _=>panic!("unexpected personal Wi-Fi read {path}"),
                }
            }else{
                st.writes.push(format!("{method} {path}"));
                if method==axum::http::Method::POST && path=="/proxy/network/api/s/default/rest/radiusprofile" {
                    let mut value:Value=serde_json::from_slice(&body).unwrap();
                    assert_eq!(value["auth_servers"][0]["ip"],"10.81.0.30");
                    assert_eq!(value["auth_servers"][0]["port"],1812);
                    assert_eq!(value["auth_servers"][0]["x_secret"].as_str().unwrap().len(),48);
                    assert_eq!(value["accounting_enabled"],false);
                    assert_eq!(value["vlan_enabled"],false);
                    assert_eq!(value["interim_update_interval"],3600);
                    assert_eq!(value["x_ca_crts"],json!([]));
                    if st.reject_create {
                        return (StatusCode::BAD_REQUEST,axum::Json(json!({"meta":{"rc":"error","msg":"api.err.InvalidPayload"}}))).into_response();
                    }
                    value["_id"]=json!("owned-profile");value["site_id"]=json!("site-internal");
                    // Real controller presentation can mask secrets and stringify ports.
                    value["auth_servers"][0]["x_secret"]=json!("********");
                    value["auth_servers"][0]["port"]=json!("1812");
                    st.profiles.push(value);
                    if st.lose_create{return StatusCode::BAD_GATEWAY.into_response();}
                    json!([{"_id":"owned-profile"}])
                }else if method==axum::http::Method::PUT && path=="/proxy/network/api/s/default/rest/wlanconf/family-wifi" {
                    let mut value:Value=serde_json::from_slice(&body).unwrap();
                    assert_eq!(value["enabled"],true);assert_eq!(value["is_guest"],true);
                    assert_eq!(value["unrelated_setting"],json!({"preserve":true}));
                    if value["security"] == "wpaeap" {
                        assert!(value.get("x_passphrase").is_none(),"Do not send an invalid empty shared password for EAP");
                        if let Some(previous) = st.wifi.get("x_passphrase") {value["x_passphrase"] = previous.clone();}
                    }
                    if !(st.ignore_security_options && value["security"]=="wpapsk") {st.wifi=value;}
                    if st.lose_wifi{return StatusCode::BAD_GATEWAY.into_response();}
                    json!([])
                }else if method==axum::http::Method::DELETE && path=="/proxy/network/api/s/default/rest/radiusprofile/owned-profile" {
                    st.profiles.clear();
                    if st.lose_delete{return StatusCode::BAD_GATEWAY.into_response();}
                    json!([])
                }else{panic!("unexpected personal Wi-Fi write {method} {path}");}
            };
            axum::Json(json!({"meta":{"rc":"ok"},"data":rows})).into_response()
        }
    });
    let (base, ca, server) = spawn_router(router).await;
    let client = SessionClient::new(
        SessionConfig::new(
            base.strip_suffix(LOCAL_BASE_PATH).unwrap(),
            "parent".into(),
            "private-fixture-login".into(),
            vec!["default".into()],
            true,
        )
        .unwrap()
        .with_trusted_ca_pem(ca),
    )
    .unwrap();
    (
        client,
        state,
        EnterpriseHook {
            now: chrono::Utc::now(),
            deny: false,
            saved: Mutex::new(vec![]),
        },
        server,
    )
}
async fn enterprise_review(
    client: &vantyr_network_unifi::session::SessionClient,
    now: chrono::DateTime<chrono::Utc>,
) -> vantyr_network_unifi::session_enterprise_execute::EnterprisePlan {
    use vantyr_network_unifi::{
        session_enterprise_execute::{EnterprisePlan, CONTRACT},
        ControllerIdentity,
    };
    let inventory = client.enterprise_inventory("default").await.unwrap();
    EnterprisePlan::new(
        ControllerIdentity {
            authority: client.authority(),
            site_id: "default".into(),
            application_version: Some("10.4.1".into()),
            api_doc_version: CONTRACT.into(),
        },
        "home",
        "family-wifi",
        &inventory,
        "10.81.0.30".parse().unwrap(),
        1812,
        "ab".repeat(24).into(),
        now,
    )
    .unwrap()
}
#[tokio::test]
async fn personal_wifi_review_switch_and_recovery_preserve_other_fields_and_hide_secrets() {
    use vantyr_network_unifi::session_enterprise_execute::{
        EnterpriseExecutor, EnterpriseJournal, EnterprisePlan,
    };
    let (client, state, hook, _server) = enterprise_changes_fixture().await;
    let original = state.lock().unwrap().wifi.clone();
    let plan = enterprise_review(&client, hook.now).await;
    let public = serde_json::to_string(plan.review()).unwrap();
    assert!(!public.contains("old-private-wifi-password"));
    assert!(!public.contains(&"ab".repeat(24)));
    let plan = EnterprisePlan::from_private_backup(&plan.private_backup().unwrap()).unwrap();
    let mut journal = EnterpriseJournal::new(&plan);
    let executor = EnterpriseExecutor::new(&client);
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert!(journal.applied);
    assert_eq!(state.lock().unwrap().wifi["security"], "wpaeap");
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().writes.len(),
        2,
        "completed apply is read-only"
    );
    executor
        .rollback(
            &plan,
            &mut journal,
            &hook,
            hook.now + chrono::Duration::minutes(6),
        )
        .await
        .unwrap();
    assert!(journal.recovered);
    let st = state.lock().unwrap();
    assert_eq!(st.wifi, original);
    assert!(st.profiles.is_empty());
    assert_eq!(st.writes.len(), 4);
    drop(st);
    executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().writes.len(), 4);
    let saved = hook.saved.lock().unwrap();
    assert!(saved
        .iter()
        .any(|j| j.profile_create_started && j.profile_id.is_none()));
    assert!(saved.iter().any(|j| j.wifi_write_started && !j.applied));
    assert!(saved.iter().any(|j| j.restore_started && !j.restored));
}
#[tokio::test]
async fn personal_wifi_lost_acknowledgements_never_duplicate_writes_or_adopt_by_name() {
    use vantyr_network_unifi::session_enterprise_execute::{EnterpriseExecutor, EnterpriseJournal};
    let (client, state, hook, _server) = enterprise_changes_fixture().await;
    let plan = enterprise_review(&client, hook.now).await;
    let mut journal = EnterpriseJournal::new(&plan);
    let executor = EnterpriseExecutor::new(&client);
    state.lock().unwrap().lose_create = true;
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert!(journal.profile_id.is_none());
    state.lock().unwrap().lose_create = false;
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert!(executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert!(executor
        .rollback_confirming_absent_profile(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert_eq!(state.lock().unwrap().writes.len(), 1);
    let (client, state, hook, _server2) = enterprise_changes_fixture().await;
    let plan = enterprise_review(&client, hook.now).await;
    let mut journal = EnterpriseJournal::new(&plan);
    let executor = EnterpriseExecutor::new(&client);
    state.lock().unwrap().lose_wifi = true;
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    state.lock().unwrap().lose_wifi = false;
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().writes.len(), 2);
    state.lock().unwrap().lose_delete = true;
    assert!(executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    state.lock().unwrap().lose_delete = false;
    executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().writes.len(), 4);
}
#[tokio::test]
async fn personal_wifi_drift_authority_expiry_and_new_profile_users_block_destructive_changes() {
    use vantyr_network_unifi::session_enterprise_execute::{EnterpriseExecutor, EnterpriseJournal};
    let (client, state, mut hook, _server) = enterprise_changes_fixture().await;
    let plan = enterprise_review(&client, hook.now).await;
    let mut journal = EnterpriseJournal::new(&plan);
    let executor = EnterpriseExecutor::new(&client);
    assert_eq!(
        executor
            .apply(
                &plan,
                &mut journal,
                &hook,
                hook.now + chrono::Duration::minutes(5)
            )
            .await,
        Err(Error::PlanExpired)
    );
    hook.deny = true;
    assert_eq!(
        executor.apply(&plan, &mut journal, &hook, hook.now).await,
        Err(Error::AuthDenied)
    );
    assert!(state.lock().unwrap().writes.is_empty());
    // A failed checkpoint means the in-memory intent must be discarded in favour
    // of durable state; no controller write occurred.
    hook.deny = false;
    journal = EnterpriseJournal::new(&plan);
    state.lock().unwrap().wifi["enabled"] = json!(false);
    assert_eq!(
        executor.apply(&plan, &mut journal, &hook, hook.now).await,
        Err(Error::StalePlan)
    );
    assert!(state.lock().unwrap().writes.is_empty());
    state.lock().unwrap().wifi["enabled"] = json!(true);
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    state.lock().unwrap().wifi["unrelated_setting"] = json!({"operator":"edit"});
    assert_eq!(
        executor
            .rollback(&plan, &mut journal, &hook, hook.now)
            .await,
        Err(Error::StalePlan)
    );
    assert_eq!(state.lock().unwrap().writes.len(), 2);
}

#[tokio::test]
async fn personal_wifi_unset_options_are_verified_before_authentication_changes() {
    use vantyr_network_unifi::session_enterprise_execute::{EnterpriseExecutor, EnterpriseJournal};
    let (client, state, hook, _server) = enterprise_changes_fixture().await;
    {
        let mut st = state.lock().unwrap();
        st.wifi
            .as_object_mut()
            .unwrap()
            .remove("radius_mac_auth_enabled");
        st.wifi
            .as_object_mut()
            .unwrap()
            .remove("hotspot2conf_enabled");
        st.wifi["private_preshared_keys"] = json!([]);
        st.wifi["private_preshared_keys_enabled"] = json!(false);
    }
    let original = state.lock().unwrap().wifi.clone();
    let plan = enterprise_review(&client, hook.now).await;
    assert!(plan.review().normalizes_options);
    let mut journal = EnterpriseJournal::new(&plan);
    let executor = EnterpriseExecutor::new(&client);
    state.lock().unwrap().lose_wifi = true;
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    assert!(journal.security_write_started);
    assert!(!journal.wifi_write_started);
    assert_eq!(state.lock().unwrap().wifi["security"], "wpapsk");
    assert!(state.lock().unwrap().profiles.is_empty());
    state.lock().unwrap().lose_wifi = false;
    executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().writes.len(),
        3,
        "Lost preparation ACK is reconciled, never repeated"
    );
    executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().wifi, original);
    assert!(journal.recovered);

    let (client, state, hook, _server2) = enterprise_changes_fixture().await;
    {
        let mut st = state.lock().unwrap();
        st.wifi
            .as_object_mut()
            .unwrap()
            .remove("hotspot2conf_enabled");
        st.ignore_security_options = true;
    }
    let plan = enterprise_review(&client, hook.now).await;
    let mut journal = EnterpriseJournal::new(&plan);
    let executor = EnterpriseExecutor::new(&client);
    assert_eq!(
        executor.apply(&plan, &mut journal, &hook, hook.now).await,
        Err(Error::StalePlan)
    );
    assert!(!journal.profile_create_started);
    assert!(!journal.wifi_write_started);
    assert_eq!(state.lock().unwrap().wifi["security"], "wpapsk");
    executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert!(journal.recovered);
    assert_eq!(
        state.lock().unwrap().writes.len(),
        1,
        "No authentication change follows missing preparation readback"
    );
}

#[tokio::test]
async fn personal_wifi_explicit_missing_profile_recovery_never_replays_creation() {
    use vantyr_network_unifi::session_enterprise_execute::{EnterpriseExecutor, EnterpriseJournal};
    let (client, state, hook, _server) = enterprise_changes_fixture().await;
    let builtin = json!({"_id":"default-profile","name":"Default","attr_hidden_id":"Default","attr_no_delete":true,"attr_no_edit":false});
    state.lock().unwrap().profiles.push(builtin.clone());
    state
        .lock()
        .unwrap()
        .wifi
        .as_object_mut()
        .unwrap()
        .remove("radius_mac_auth_enabled");
    let before = state.lock().unwrap().wifi.clone();
    let plan = enterprise_review(&client, hook.now).await;
    let mut journal = EnterpriseJournal::new(&plan);
    let executor = EnterpriseExecutor::new(&client);
    state.lock().unwrap().reject_create = true;
    assert!(matches!(
        executor.apply(&plan, &mut journal, &hook, hook.now).await,
        Err(Error::CreationRejected { status: 400, .. })
    ));
    assert!(!journal.wifi_write_started);
    assert!(executor
        .rollback(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
    executor
        .rollback_confirming_absent_profile(&plan, &mut journal, &hook, hook.now)
        .await
        .unwrap();
    assert!(journal.recovered && journal.profile_absence_confirmed);
    assert_eq!(
        state.lock().unwrap().profiles,
        vec![builtin],
        "The pre-existing built-in profile must remain exact"
    );
    let mut restored = state.lock().unwrap().wifi.clone();
    assert_eq!(
        restored
            .as_object_mut()
            .unwrap()
            .remove("radius_mac_auth_enabled"),
        Some(json!(false))
    );
    assert_eq!(
        restored, before,
        "Only the reviewed explicit disabled default may remain"
    );
    assert_eq!(
        state
            .lock()
            .unwrap()
            .writes
            .iter()
            .filter(|s| s.starts_with("POST "))
            .count(),
        1
    );
    assert!(executor
        .apply(&plan, &mut journal, &hook, hook.now)
        .await
        .is_err());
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
