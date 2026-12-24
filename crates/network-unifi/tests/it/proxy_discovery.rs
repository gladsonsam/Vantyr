//! Pure proxy-discovery planner and fixed content builder tests.
//! No controller, credential, listener or network access is used.

use chrono::{DateTime, Utc};
use serde_json::json;
use vantyr_network_unifi::planner::plan_with_proxy;
use vantyr_network_unifi::proxy_discovery::{
    generate_pac, validate_pac_url, ProxyEndpoint, ProxySetupInputs, WpadReplacementApproval,
    WPAD_PATH,
};
use vantyr_network_unifi::*;

const PAC_URL: &str = "http://wpad.home.example/wpad.dat";

fn identity() -> ControllerIdentity {
    ControllerIdentity {
        authority: "192.168.1.1".to_owned(),
        site_id: "site-a".to_owned(),
        application_version: Some("9.1.0".to_owned()),
        api_doc_version: API_DOC_VERSION.to_owned(),
    }
}

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn gateway(
    id: &str,
    ipv6: bool,
    wpad: Option<&str>,
    dns_override: Option<Vec<&str>>,
) -> NetworkObservation {
    let mut dhcp = json!({"mode": "SERVER"});
    if let Some(value) = wpad {
        dhcp["wpadUrl"] = json!(value);
    }
    if let Some(values) = dns_override {
        dhcp["dnsServerIpAddressesOverride"] = json!(values);
    }
    let mut raw = json!({
        "id": id,
        "name": "Home",
        "management": "GATEWAY",
        "vlanId": 20,
        "enabled": true,
        "unrelatedFutureField": {"keep": 7},
        "ipv4Configuration": {"dhcpConfiguration": dhcp}
    });
    if ipv6 {
        raw["ipv6Configuration"] = json!({
            "interfaceType": "PREFIX_DELEGATION",
            "routerAdvertisement": {"priority": "MEDIUM"},
            "clientAddressAssignment": {"slaacEnabled": true}
        });
    }
    NetworkObservation::from_raw(raw)
}

fn switch_managed(id: &str) -> NetworkObservation {
    NetworkObservation::from_raw(json!({
        "id": id, "name": "Servers", "management": "SWITCH", "vlanId": 30, "enabled": true,
        "deviceId": "switch-1",
        "ipv4Configuration": {"dhcpConfiguration": {"mode": "SERVER"}}
    }))
}

fn unmanaged(id: &str) -> NetworkObservation {
    NetworkObservation::from_raw(json!({
        "id": id, "name": "Guest", "management": "UNMANAGED", "vlanId": 40, "enabled": true
    }))
}

fn relay(id: &str) -> NetworkObservation {
    NetworkObservation::from_raw(json!({
        "id": id, "name": "Relay", "management": "GATEWAY", "vlanId": 50, "enabled": true,
        "ipv4Configuration": {"dhcpConfiguration": {
            "mode": "RELAY", "dhcpServerIpAddresses": ["192.168.0.1"]
        }}
    }))
}

fn unknown_management(id: &str) -> NetworkObservation {
    NetworkObservation::from_raw(json!({
        "id": id, "name": "Odd", "management": "FUTURE_KIND", "vlanId": 60, "enabled": true
    }))
}

fn setup(network: NetworkObservation) -> SetupInputs {
    SetupInputs {
        identity: identity(),
        networks: vec![network],
        workers: vec![WorkerEndpoint {
            label: "dns-1".to_owned(),
            ipv4: Some("10.0.0.10".parse().unwrap()),
            ipv6: Some("fd00::10".parse().unwrap()),
        }],
        dependency_evidence: DependencyEvidence {
            vantyr_dns_reachable: true,
            external_port_53_mapped_to_worker: true,
        },
        api_update_supported: true,
        operator_approved_dns_override: false,
        now: now(),
        ttl_secs: 600,
    }
}

fn proxy_inputs(network_id: &str, pac_url: &str) -> ProxySetupInputs {
    ProxySetupInputs {
        selected_network_id: network_id.to_owned(),
        pac_url: pac_url.to_owned(),
        proxy_endpoints: vec![
            ProxyEndpoint::new("p1", "10.0.0.10", 8080),
            ProxyEndpoint::new("p2", "proxy.example.com", 3128),
        ],
        approved_wpad_replacement: None,
        proxy_readiness_evidence: Some("endpoint check from a test client".to_owned()),
        trust_enrollment_evidence: Some(
            "separate managed-device trust workflow accepted".to_owned(),
        ),
        client_auth_readiness_evidence: Some(
            "test client accepted Basic proxy authentication".to_owned(),
        ),
    }
}

#[test]
fn gateway_server_appends_wpad_change_and_refreshes_fingerprint() {
    let observation = gateway("n1", false, None, None);
    let base = plan(&setup(observation.clone())).unwrap();
    let planned =
        plan_with_proxy(&setup(observation.clone()), &proxy_inputs("n1", PAC_URL)).unwrap();

    assert_eq!(planned.disposition, PlanDisposition::Ready);
    assert_eq!(planned.changes.len(), base.changes.len() + 1);
    let wpad = planned
        .changes
        .iter()
        .find(|change| change.field_path == WPAD_PATH)
        .unwrap();
    assert_eq!(wpad.network_id, "n1");
    assert_eq!(wpad.before, BeforeValue::Absent);
    assert_eq!(wpad.proposed, json!(PAC_URL));
    assert!(wpad.note.is_some());
    assert_ne!(planned.fingerprint, base.fingerprint);
    assert!(plan_integrity_holds(&planned));

    assert_eq!(planned.dependencies.len(), base.dependencies.len() + 3);
    assert!(planned
        .dependencies
        .iter()
        .filter(|dep| dep.name.contains("evidence"))
        .all(|dep| dep.satisfied));
    assert!(planned
        .manual_steps
        .iter()
        .any(|step| step.contains("clients may ignore it")));
    assert!(planned
        .manual_steps
        .iter()
        .any(|step| step.contains("trust enrollment")));
    assert!(planned
        .verification_steps
        .iter()
        .any(|step| step.contains(PAC_URL)));
    assert_eq!(
        get_field(&observation.raw, "unrelatedFutureField.keep"),
        Some(&json!(7))
    );
}

#[test]
fn same_existing_wpad_value_is_idempotent() {
    let observation = gateway("n1", false, Some(PAC_URL), None);
    let planned = plan_with_proxy(&setup(observation), &proxy_inputs("n1", PAC_URL)).unwrap();
    assert_eq!(planned.disposition, PlanDisposition::Ready);
    assert!(planned
        .changes
        .iter()
        .all(|change| change.field_path != WPAD_PATH));
    assert!(planned
        .verification_steps
        .iter()
        .any(|step| step.contains("already advertises")));
}

#[test]
fn existing_wpad_is_retained_unless_exact_approval_matches() {
    let old = "http://old.home.example/wpad.dat";
    let new = "http://new.home.example/wpad.dat";
    let observation = gateway("n1", false, Some(old), None);
    let mut proxy = proxy_inputs("n1", new);

    let retained = plan_with_proxy(&setup(observation.clone()), &proxy).unwrap();
    assert_eq!(retained.disposition, PlanDisposition::NeedsManual);
    assert!(retained
        .changes
        .iter()
        .all(|change| change.field_path != WPAD_PATH));
    assert!(retained
        .manual_steps
        .iter()
        .any(|step| step.contains("retains its existing WPAD")));

    proxy.approved_wpad_replacement = Some(WpadReplacementApproval::new("n1", old));
    let replaced = plan_with_proxy(&setup(observation.clone()), &proxy).unwrap();
    let wpad = replaced
        .changes
        .iter()
        .find(|change| change.field_path == WPAD_PATH)
        .unwrap();
    assert_eq!(wpad.before, BeforeValue::Present(json!(old)));
    assert_eq!(wpad.proposed, json!(new));
    assert!(plan_integrity_holds(&replaced));

    // A stale current value does not authorise a write.
    proxy.approved_wpad_replacement = Some(WpadReplacementApproval::new(
        "n1",
        "http://stale.home.example/wpad.dat",
    ));
    let stale = plan_with_proxy(&setup(observation.clone()), &proxy).unwrap();
    assert_eq!(stale.disposition, PlanDisposition::NeedsManual);
    assert!(stale
        .changes
        .iter()
        .all(|change| change.field_path != WPAD_PATH));

    // Approval for a different network does not authorise a write either.
    proxy.approved_wpad_replacement = Some(WpadReplacementApproval::new("n2", old));
    let wrong_network = plan_with_proxy(&setup(observation), &proxy).unwrap();
    assert_eq!(wrong_network.disposition, PlanDisposition::NeedsManual);
    assert!(wrong_network
        .changes
        .iter()
        .all(|change| change.field_path != WPAD_PATH));
}

#[test]
fn unsupported_networks_never_write_wpad() {
    for observation in [
        switch_managed("n1"),
        unmanaged("n1"),
        relay("n1"),
        unknown_management("n1"),
    ] {
        let planned = plan_with_proxy(&setup(observation), &proxy_inputs("n1", PAC_URL)).unwrap();
        assert!(
            planned
                .changes
                .iter()
                .all(|change| change.field_path != WPAD_PATH),
            "proposed a WPAD write for an unsupported network"
        );
        assert_ne!(planned.disposition, PlanDisposition::Ready);
        assert!(planned
            .manual_steps
            .iter()
            .any(|step| step.contains("do not propose a WPAD write")));
        assert!(plan_integrity_holds(&planned));
    }
}

#[test]
fn dns_ipv6_split_and_port53_dependencies_are_preserved() {
    // IPv6 and the port-53 mapping dependency survive unchanged.
    let mut input = setup(gateway("n1", true, None, None));
    input.dependency_evidence.external_port_53_mapped_to_worker = false;
    let planned = plan_with_proxy(&input, &proxy_inputs("n1", PAC_URL)).unwrap();
    assert!(planned
        .dependencies
        .iter()
        .any(|dep| dep.name.contains("15353") && !dep.satisfied));
    assert!(planned
        .changes
        .iter()
        .any(|change| change.field_path == IPV6_DNS_PATH));
    assert!(planned
        .changes
        .iter()
        .any(|change| change.field_path == WPAD_PATH));
    assert!(planned
        .manual_steps
        .iter()
        .any(|step| step.contains("IPv6")));

    // Existing DNS overrides (possible split DNS) are still preserved.
    let with_split = plan_with_proxy(
        &setup(gateway("n1", false, None, Some(vec!["10.9.9.9"]))),
        &proxy_inputs("n1", PAC_URL),
    )
    .unwrap();
    assert!(with_split
        .changes
        .iter()
        .all(|change| change.field_path != IPV4_DNS_PATH));
    assert!(with_split
        .manual_steps
        .iter()
        .any(|step| step.contains("split DNS")));
}

#[test]
fn fixed_pac_output_is_exact_and_bounded() {
    let content = generate_pac(&[
        ProxyEndpoint::new("p1", "10.0.0.10", 8080),
        ProxyEndpoint::new("p2", "proxy.example.com", 3128),
    ])
    .unwrap();
    assert_eq!(
        content,
        "function FindProxyForURL(url, host) {\n  return \"PROXY 10.0.0.10:8080; PROXY proxy.example.com:3128\";\n}\n"
    );
    assert!(content.len() <= 4096);
    assert!(!content.contains("DIRECT"));
    assert!(!content.contains("eval"));
    assert!(!content.contains("password"));

    let ipv6 = generate_pac(&[ProxyEndpoint::new("p1", "fd00::10", 8080)]).unwrap();
    assert!(ipv6.contains("PROXY [fd00::10]:8080"));
}

#[test]
fn pac_builder_rejects_injection_oversize_port_zero_and_empty_sets() {
    assert!(generate_pac(&[]).is_err());
    assert!(generate_pac(&[ProxyEndpoint::new(
        "bad",
        "proxy.example.com\";alert(1)//",
        8080
    )])
    .is_err());
    assert!(generate_pac(&[ProxyEndpoint::new("p1", "10.0.0.10", 0)]).is_err());
    let too_many: Vec<ProxyEndpoint> = (0..5)
        .map(|i| ProxyEndpoint::new(format!("p{i}"), format!("10.0.0.{}", i + 10), 8080))
        .collect();
    assert!(generate_pac(&too_many).is_err());
    let too_long = "a".repeat(300);
    assert!(generate_pac(&[ProxyEndpoint::new("p1", too_long, 8080)]).is_err());
}

#[test]
fn pac_url_userinfo_query_fragment_port_zero_and_script_chars_are_rejected() {
    for bad in [
        "http://user:pass@wpad.home.example/wpad.dat",
        "http://wpad.home.example:0/wpad.dat",
        "http://wpad.home.example/wpad.dat?q=1",
        "http://wpad.home.example/wpad.dat#f",
        "file:///etc/passwd",
        "http://wpad.home.example/wpad\".dat",
    ] {
        assert!(validate_pac_url(bad).is_err(), "accepted bad URL {bad}");
    }
    assert_eq!(validate_pac_url(PAC_URL).unwrap(), PAC_URL);

    let mut proxy = proxy_inputs("n1", "http://user@wpad.home.example/wpad.dat");
    let observation = gateway("n1", false, None, None);
    assert!(matches!(
        plan_with_proxy(&setup(observation), &proxy),
        Err(Error::InvalidPlan(_))
    ));

    proxy = proxy_inputs("n1", PAC_URL);
    proxy.proxy_endpoints.clear();
    assert!(matches!(
        plan_with_proxy(&setup(gateway("n1", false, None, None)), &proxy),
        Err(Error::InvalidPlan(_))
    ));
}

#[test]
fn exactly_one_selected_network_and_matching_id_are_required() {
    let mut input = setup(gateway("n1", false, None, None));
    input.networks.push(gateway("n2", false, None, None));
    assert!(matches!(
        plan_with_proxy(&input, &proxy_inputs("n1", PAC_URL)),
        Err(Error::InvalidPlan(_))
    ));

    let input = setup(gateway("n1", false, None, None));
    assert!(matches!(
        plan_with_proxy(&input, &proxy_inputs("n2", PAC_URL)),
        Err(Error::InvalidPlan(_))
    ));
}

#[test]
fn missing_readiness_evidence_stays_an_explicit_unsatisfied_dependency() {
    let mut proxy = proxy_inputs("n1", PAC_URL);
    proxy.proxy_readiness_evidence = None;
    proxy.trust_enrollment_evidence = None;
    proxy.client_auth_readiness_evidence = None;
    let planned = plan_with_proxy(&setup(gateway("n1", false, None, None)), &proxy).unwrap();

    assert_eq!(planned.disposition, PlanDisposition::NeedsManual);
    let evidence_deps: Vec<&Dependency> = planned
        .dependencies
        .iter()
        .filter(|dep| dep.name.contains("evidence"))
        .collect();
    assert_eq!(evidence_deps.len(), 3);
    assert!(evidence_deps.iter().all(|dep| !dep.satisfied));
    assert!(evidence_deps
        .iter()
        .all(|dep| dep.evidence.contains("cannot prove coverage")));
    assert!(planned
        .manual_steps
        .iter()
        .any(|step| step.contains("no credential, token or private key")));
}

#[test]
fn malformed_existing_wpad_is_never_reinterpreted_as_absent() {
    for value in [json!(null), json!(42), json!({"url": PAC_URL})] {
        let mut network = gateway("n1", false, None, None);
        network.raw["ipv4Configuration"]["dhcpConfiguration"]["wpadUrl"] = value;
        let result = plan_with_proxy(&setup(network), &proxy_inputs("n1", PAC_URL));
        assert!(matches!(
            result,
            Err(Error::Unsupported("network WPAD shape"))
        ));
    }
}
