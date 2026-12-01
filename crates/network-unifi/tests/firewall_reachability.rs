use serde_json::{json, Value};
use vantyr_network_unifi::{
    session_firewall::{Access, FirewallInventory, Protocol, ServiceFlow},
    Error,
};

fn networks() -> Vec<Value> {
    vec![
        json!({"_id":"family","purpose":"corporate","enabled":true,"ip_subnet":"10.70.8.1/24"}),
        json!({"_id":"services","purpose":"corporate","enabled":true,"ip_subnet":"10.71.9.1/24"}),
    ]
}
fn zones() -> Vec<Value> {
    vec![
        json!({"_id":"inside","zone_key":"internal","network_ids":["family","services"]}),
        json!({"_id":"outside","zone_key":"external","network_ids":[]}),
    ]
}
fn flow() -> ServiceFlow {
    ServiceFlow {
        address: "10.71.9.44".parse().unwrap(),
        protocol: Protocol::Udp,
        port: 53,
    }
}
fn rule(id: &str, index: i64, action: &str) -> Value {
    json!({"_id":id,"enabled":true,"index":index,"action":action,"protocol":"all","ip_version":"IPV4",
        "connection_state_type":"ALL","connection_states":[],"schedule":{"mode":"ALWAYS"},
        "source":{"zone_id":"inside","matching_target":"ANY","port_matching_type":"ANY"},
        "destination":{"zone_id":"inside","matching_target":"ANY","port_matching_type":"ANY"}})
}
fn inventory(policies: Vec<Value>, groups: Vec<Value>) -> FirewallInventory {
    FirewallInventory::parse(networks(), Some(zones()), Some(policies), groups, vec![]).unwrap()
}
fn access(inv: &FirewallInventory) -> Access {
    inv.assess("family", &[flow()]).unwrap()[0].access
}

#[test]
fn disabled_ipsec_match_retains_controller_type_without_changing_access() {
    let mut allow = rule("allow", 1, "ALLOW");
    allow["match_ip_sec"] = json!(false);
    allow["match_ip_sec_type"] = json!("MATCH");
    assert_eq!(
        access(&inventory(
            vec![allow.clone(), rule("deny", 2, "BLOCK")],
            vec![]
        )),
        Access::AllowedByPolicy
    );
    allow["match_ip_sec"] = json!(true);
    assert_eq!(
        access(&inventory(vec![allow, rule("deny", 2, "BLOCK")], vec![])),
        Access::Unknown
    );
}

#[test]
fn flat_and_already_allowed_networks_do_not_acquire_exceptions() {
    let inv = inventory(vec![], vec![]);
    let same = ServiceFlow {
        address: "10.70.8.90".parse().unwrap(),
        ..flow()
    };
    assert_eq!(
        inv.assess("family", std::slice::from_ref(&same)).unwrap()[0].access,
        Access::SameSubnet
    );
    assert!(inv.exceptions("family", &[same]).unwrap().is_empty());
    let inv = inventory(vec![rule("default-allow", 2147483647, "ALLOW")], vec![]);
    assert_eq!(access(&inv), Access::AllowedByPolicy);
    assert!(inv.exceptions("family", &[flow()]).unwrap().is_empty());
}
#[test]
fn modern_isolation_is_detected_even_with_an_empty_legacy_collection() {
    let mut old = rule("old-dns", 10000, "ALLOW");
    old["destination"] = json!({"zone_id":"inside","matching_target":"IP","matching_target_type":"SPECIFIC",
        "ips":["10.71.9.20"],"port_matching_type":"SPECIFIC","port":"53"});
    let inv = inventory(
        vec![
            old,
            rule("isolate", 10001, "BLOCK"),
            rule("default", 2147483647, "ALLOW"),
        ],
        vec![],
    );
    assert_eq!(access(&inv), Access::BlockedByPolicy);
    let drafts = inv.exceptions("family", &[flow()]).unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].network_id, "family");
    assert_eq!(drafts[0].flow, flow());
    assert_eq!(drafts[0].before_rule_id, "isolate");
    assert_eq!(drafts[0].source_zone_id, "inside");
}
#[test]
fn disabled_and_late_exceptions_cannot_hide_an_earlier_deny() {
    let mut disabled = rule("disabled", 1, "ALLOW");
    disabled["enabled"] = json!(false);
    let inv = inventory(
        vec![
            rule("late", 9, "ALLOW"),
            rule("deny", 8, "REJECT"),
            disabled,
        ],
        vec![],
    );
    let a = inv.assess("family", &[flow()]).unwrap();
    assert_eq!(a[0].access, Access::BlockedByPolicy);
    assert_eq!(a[0].rule_id.as_deref(), Some("deny"));
}
#[test]
fn address_and_port_groups_and_opposite_matching_are_preserved() {
    let mut allow = rule("dns", 2, "ALLOW");
    allow["source"] = json!({"zone_id":"inside","matching_target":"IP","matching_target_type":"OBJECT",
        "ip_group_id":"locals","port_matching_type":"ANY"});
    allow["destination"] = json!({"zone_id":"inside","matching_target":"IP","matching_target_type":"SPECIFIC",
        "ips":["10.71.9.20"],"match_opposite_ips":true,"port_matching_type":"OBJECT","port_group_id":"dns-ports"});
    let groups = vec![
        json!({"_id":"locals","group_type":"address-group","group_members":["10.0.0.0/8"]}),
        json!({"_id":"dns-ports","group_type":"port-group","group_members":["52-54","443"]}),
    ];
    assert_eq!(
        access(&inventory(
            vec![allow.clone(), rule("block", 4, "BLOCK")],
            groups.clone()
        )),
        Access::AllowedByPolicy
    );
    allow["destination"]["match_opposite_ports"] = json!(true);
    assert_eq!(
        access(&inventory(vec![allow, rule("block", 4, "BLOCK")], groups)),
        Access::BlockedByPolicy
    );
}
#[test]
fn partial_source_matches_do_not_claim_access_for_the_whole_network() {
    let mut r = rule("half", 1, "ALLOW");
    r["source"] = json!({"zone_id":"inside","matching_target":"IP","matching_target_type":"SPECIFIC",
        "ips":["10.70.8.0/25"],"port_matching_type":"ANY"});
    assert_eq!(
        access(&inventory(
            vec![r.clone(), rule("block", 2, "BLOCK")],
            vec![]
        )),
        Access::Unknown
    );
    r["source"]["ips"] = json!(["10.70.8.0/25", "10.70.8.128/25"]);
    assert_eq!(access(&inventory(vec![r], vec![])), Access::AllowedByPolicy);
}
#[test]
fn unrelated_rules_and_established_only_rules_do_not_match_new_connections() {
    let mut unrelated = rule("another-network", 1, "BLOCK");
    unrelated["source"] = json!({"zone_id":"inside","matching_target":"NETWORK","network_ids":["services"],"port_matching_type":"ANY"});
    unrelated["unsupported_application_filter"] = json!(true);
    let mut existing = rule("return", 2, "ALLOW");
    existing["connection_state_type"] = json!("RESPOND_ONLY");
    let inv = inventory(vec![unrelated, existing, rule("block", 3, "BLOCK")], vec![]);
    assert_eq!(access(&inv), Access::BlockedByPolicy);
}
#[test]
fn unknown_matchers_missing_groups_and_ambiguous_order_stop_automatic_planning() {
    let mut r = rule("scheduled", 1, "ALLOW");
    r["schedule"] = json!({"mode":"CUSTOM"});
    let inv = inventory(vec![r, rule("block", 2, "BLOCK")], vec![]);
    assert_eq!(access(&inv), Access::Unknown);
    assert!(inv.exceptions("family", &[flow()]).unwrap().is_empty());
    let inv = inventory(
        vec![rule("first", 1, "ALLOW"), rule("second", 1, "BLOCK")],
        vec![],
    );
    assert_eq!(access(&inv), Access::Unknown);
    let mut r = rule("group", 1, "ALLOW");
    r["source"] = json!({"zone_id":"inside","matching_target":"IP","matching_target_type":"OBJECT","ip_group_id":"missing","port_matching_type":"ANY"});
    assert_eq!(access(&inventory(vec![r], vec![])), Access::Unknown);
}
#[test]
fn unsupported_legacy_and_ipv6_are_not_treated_as_an_empty_allowing_firewall() {
    let inv = FirewallInventory::parse(
        networks(),
        None,
        None,
        vec![],
        vec![json!({"_id":"legacy-block","enabled":true,"action":"drop","ruleset":"LAN_IN"})],
    )
    .unwrap();
    assert_eq!(access(&inv), Access::Unknown);
    let inv = inventory(vec![rule("allow", 1, "ALLOW")], vec![]);
    let ipv6 = ServiceFlow {
        address: "2001:db8::44".parse().unwrap(),
        ..flow()
    };
    assert_eq!(
        inv.assess("family", &[ipv6]).unwrap()[0].access,
        Access::Unknown
    );
}
#[test]
fn fingerprints_ignore_hit_counters_but_detect_rule_and_group_changes() {
    let a = rule("first", 1, "ALLOW");
    let b = rule("second", 2, "BLOCK");
    let first = inventory(vec![a.clone(), b.clone()], vec![])
        .fingerprint()
        .unwrap();
    let mut counted = a.clone();
    counted["hits"] = json!(999);
    counted["last_hit"] = json!(123456789);
    assert_eq!(
        first,
        inventory(vec![b.clone(), counted], vec![])
            .fingerprint()
            .unwrap()
    );
    let mut moved = a;
    moved["index"] = json!(3);
    assert_ne!(
        first,
        inventory(vec![moved, b], vec![]).fingerprint().unwrap()
    );
}
#[test]
fn duplicate_controller_ids_and_unbounded_inputs_are_rejected() {
    assert!(matches!(
        FirewallInventory::parse(
            networks(),
            Some(zones()),
            Some(vec![rule("same", 1, "ALLOW"), rule("same", 2, "BLOCK")]),
            vec![],
            vec![]
        ),
        Err(Error::Malformed(_))
    ));
    let inv = inventory(vec![], vec![]);
    assert!(inv.assess("family", &vec![flow(); 33]).is_err());
    let invalid = ServiceFlow { port: 0, ..flow() };
    assert!(inv.assess("family", &[invalid]).is_err());
}

#[test]
fn a_conditional_allow_does_not_conceal_a_later_definite_allow() {
    let mut conditional = rule("one-client", 1, "ALLOW");
    conditional["source"] = json!({"zone_id":"inside","matching_target":"CLIENT","client_macs":["02:00:00:00:00:01"],"port_matching_type":"ANY"});
    assert_eq!(
        access(&inventory(
            vec![conditional.clone(), rule("network-allow", 2, "ALLOW")],
            vec![]
        )),
        Access::AllowedByPolicy
    );
    assert_eq!(
        access(&inventory(
            vec![conditional, rule("network-deny", 2, "BLOCK")],
            vec![]
        )),
        Access::Unknown,
        "a possibly matching client allow prevents claiming every client is blocked"
    );
}

#[test]
fn access_plan_rejects_capacity_before_any_firewall_write() {
    use vantyr_network_unifi::{
        session_firewall_execute::{FirewallPlan, CONTRACT},
        ControllerIdentity,
    };
    let mut rules: Vec<_> = (0..400)
        .map(|i| rule(&format!("existing-{i}"), i, "BLOCK"))
        .collect();
    for r in &mut rules {
        r["predefined"] = json!(false);
    }
    rules[399]["predefined"] = json!(true);
    let full = inventory(rules, vec![]);
    assert!(matches!(
        FirewallPlan::new(
            ControllerIdentity {
                authority: "https://controller.example".into(),
                site_id: "default".into(),
                application_version: Some("fixture".into()),
                api_doc_version: CONTRACT.into(),
            },
            "family".into(),
            vec![flow()],
            &full,
            chrono::Utc::now()
        ),
        Err(Error::Unsupported("firewall policy capacity"))
    ));
}
