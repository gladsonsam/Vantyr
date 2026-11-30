use serde_json::{json, Value};
use vantyr_network_unifi::{
    session_enterprise::{EnterpriseInventory, PreparationIssue},
    Error,
};
fn wifi() -> Value {
    json!({"_id":"family-wifi","name":"Family","networkconf_id":"family","enabled":false,
    "security":"wpapsk","wpa_mode":"wpa2","radius_mac_auth_enabled":false,"hotspot2conf_enabled":false,
    "ap_group_mode":"groups","ap_group_ids":["selected"],"x_passphrase":"private-old-wifi-key"})
}
fn profile() -> Value {
    json!({"_id":"old-profile","name":"Office","use_usg_auth_server":false,"accounting_enabled":true,
    "tls_enabled":false,"vlan_enabled":false,"auth_servers":[{"ip":"10.81.9.12","port":"1812","x_secret":"private-radius-secret"}],
    "acct_servers":[{"ip":"10.81.9.12","port":1813,"x_secret":"private-accounting-secret"}],"x_client_private_key":"private-certificate-key"})
}
fn ap(id: &str, mac: &str, ip: &str) -> Value {
    json!({"_id":id,"name":id,"type":"uap","adopted":true,"state":1,"ip":ip,"mac":mac,"x_ssh_password":"private-ssh-secret"})
}
fn inventory(
    wifi: Value,
    profiles: Vec<Value>,
    aps: Vec<Value>,
    groups: Vec<Value>,
) -> EnterpriseInventory {
    EnterpriseInventory::parse(vec![wifi], profiles, aps, groups).unwrap()
}
#[test]
fn selected_groups_only_export_safe_metadata_and_exact_nas() {
    let inv = inventory(
        wifi(),
        vec![profile()],
        vec![
            ap("one", "aa:bb:cc:dd:ee:01", "10.81.9.21"),
            ap("other", "aa:bb:cc:dd:ee:02", "10.81.9.22"),
        ],
        vec![json!({"_id":"selected","device_macs":["AA:BB:CC:DD:EE:01"]})],
    );
    let c = inv.candidate("family", "family-wifi").unwrap();
    assert!(c.issues.is_empty());
    assert!(!c.enabled);
    assert_eq!(c.access_points.len(), 1);
    assert_eq!(c.access_points[0].id, "one");
    let public = serde_json::to_string(&(c, inv.radius_profiles())).unwrap();
    for secret in [
        "private-old-wifi-key",
        "private-radius-secret",
        "private-accounting-secret",
        "private-certificate-key",
        "private-ssh-secret",
    ] {
        assert!(!public.contains(secret));
    }
    assert!(matches!(
        inv.candidate("another-network", "family-wifi"),
        Err(Error::Missing)
    ));
}
#[test]
fn absent_group_members_and_unknown_scope_never_mean_all_access_points() {
    for mode in ["groups", "devices", "unknown"] {
        let mut w = wifi();
        w["ap_group_mode"] = json!(mode);
        let inv = inventory(
            w,
            vec![],
            vec![ap("one", "aa:bb:cc:dd:ee:01", "10.81.9.21")],
            vec![json!({"_id":"selected"})],
        );
        let c = inv.candidate("family", "family-wifi").unwrap();
        assert!(c.access_points.is_empty());
        assert!(c.issues.contains(&PreparationIssue::UnknownApScope));
    }
}
#[test]
fn all_mode_respects_adoption_and_reports_missing_or_duplicate_nas_addresses() {
    let mut w = wifi();
    w["ap_group_mode"] = json!("all");
    let mut unadopted = ap("unadopted", "aa:bb:cc:dd:ee:03", "10.81.9.23");
    unadopted["adopted"] = json!(false);
    let mut offline = ap("offline", "aa:bb:cc:dd:ee:02", "10.81.9.21");
    offline["state"] = json!(0);
    let inv = inventory(
        w,
        vec![],
        vec![
            ap("one", "aa:bb:cc:dd:ee:01", "10.81.9.21"),
            offline,
            unadopted,
        ],
        vec![],
    );
    let c = inv.candidate("family", "family-wifi").unwrap();
    assert_eq!(c.access_points.len(), 2);
    assert!(c.issues.contains(&PreparationIssue::OfflineAccessPoint));
    assert!(c.issues.contains(&PreparationIssue::DuplicateNasAddress));
}
#[test]
fn managed_profile_unknown_fields_and_masked_psk_stay_explicit() {
    let mut w = wifi();
    w["security"] = json!("wpaeap");
    w["radiusprofile_id"] = json!("old-profile");
    let mut p = profile();
    p["use_usg_auth_server"] = json!(true);
    p["auth_servers"] = json!([{}]);
    p["vlan_enabled"] = json!(true);
    p["tls_enabled"] = json!(true);
    let inv = inventory(w, vec![p], vec![], vec![]);
    let c = inv.candidate("family", "family-wifi").unwrap();
    assert_eq!(
        c.current_profile.unwrap().authentication_servers[0].address,
        None
    );
    assert!(c.issues.contains(&PreparationIssue::DynamicVlan));
    assert!(c.issues.contains(&PreparationIssue::ExistingRadiusTls));
    let mut w = wifi();
    w["x_passphrase"] = json!("********");
    w.as_object_mut().unwrap().remove("radius_mac_auth_enabled");
    let inv = inventory(w, vec![], vec![], vec![]);
    let c = inv.candidate("family", "family-wifi").unwrap();
    assert!(c
        .issues
        .contains(&PreparationIssue::PriorSharedKeyUnavailable));
    assert!(c.issues.contains(&PreparationIssue::UnknownSecurityOptions));
}
#[test]
fn malformed_duplicates_and_bounds_do_not_become_partial_inventory() {
    assert!(matches!(
        EnterpriseInventory::parse(vec![wifi(), wifi()], vec![], vec![], vec![]),
        Err(Error::Malformed(_))
    ));
    let mut p = profile();
    p["auth_servers"][0]["port"] = json!(65536);
    assert!(EnterpriseInventory::parse(vec![wifi()], vec![p], vec![], vec![]).is_err());
    assert!(matches!(
        EnterpriseInventory::parse(vec![wifi(); 401], vec![], vec![], vec![]),
        Err(Error::LimitExceeded(_))
    ));
}

#[test]
fn private_key_arrays_are_not_boolean_flags_and_are_never_projected() {
    let mut w = wifi();
    w["private_preshared_keys"] = json!([]);
    w["private_preshared_keys_enabled"] = json!(false);
    let inv = inventory(
        w.clone(),
        vec![],
        vec![ap("one", "aa:bb:cc:dd:ee:01", "10.81.9.21")],
        vec![json!({"_id":"selected","device_macs":["aa:bb:cc:dd:ee:01"]})],
    );
    assert!(inv
        .candidate("family", "family-wifi")
        .unwrap()
        .issues
        .is_empty());
    w["private_preshared_keys"] = json!([{"x_passphrase":"never-project-private-key"}]);
    let inv = inventory(w, vec![], vec![], vec![]);
    let c = inv.candidate("family", "family-wifi").unwrap();
    assert!(c.issues.contains(&PreparationIssue::UnknownSecurityOptions));
    assert!(!serde_json::to_string(&c)
        .unwrap()
        .contains("never-project-private-key"));
}
