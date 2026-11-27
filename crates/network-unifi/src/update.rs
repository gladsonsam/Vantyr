//! Validated write-DTO construction for the official `PUT` network route.
//!
//! This module performs no I/O. It turns a bounded `Network details` JSON
//! document into the `Create or update Network` body from the official OpenAPI
//! contract (`10.6.109`). Only the three documented read-only response fields
//! (`id`, `default`, `metadata`) are removed. Every other field is preserved
//! exactly, but the document is first checked against explicit typed shapes so
//! an unknown management kind, a missing required field, a bad nested
//! DHCP/IPv6 discriminator or an out-of-range value fails before a request is
//! ever built. No API key or raw body value is placed in an error or `Debug`.

use std::fmt;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::{config::validate_resource_id, error::Error};

const LABEL: &str = "network update";

/// Present in `Network details` only; never accepted in the update DTO.
const READ_ONLY_FIELDS: [&str; 3] = ["id", "default", "metadata"];

/// Documented on gateway networks, absent from switch/unmanaged update shapes.
const GATEWAY_ONLY_TOP_FIELDS: [&str; 4] = [
    "internetAccessEnabled",
    "mdnsForwardingEnabled",
    "zoneId",
    "ipv6Configuration",
];

/// Managed-network fields an `UNMANAGED` update DTO does not define.
const MANAGED_ONLY_TOP_FIELDS: [&str; 8] = [
    "cellularBackupEnabled",
    "deviceId",
    "internetAccessEnabled",
    "ipv4Configuration",
    "ipv6Configuration",
    "isolationEnabled",
    "mdnsForwardingEnabled",
    "zoneId",
];

/// Gateway DHCP-server fields; the switch DHCP-server schema omits them.
/// `wpadUrl` is the known official Web Proxy Auto-Discovery string field.
const GATEWAY_ONLY_DHCP_FIELDS: [&str; 8] = [
    "ntpServerIpAddresses",
    "option43Value",
    "pingConflictDetectionEnabled",
    "pxeConfiguration",
    "tftpServerAddress",
    "timeOffsetSeconds",
    "winsServerIpAddresses",
    "wpadUrl",
];

const MAX_LEASE_SECONDS: i64 = 31_536_000;

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IpRange {
    start: String,
    stop: String,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DhcpGuardShape {
    trusted_dhcp_server_ip_addresses: Vec<String>,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DhcpShape {
    mode: String,
    #[serde(default)]
    ip_address_range: Option<Value>,
    #[serde(default)]
    lease_time_seconds: Option<i64>,
    #[serde(default)]
    ping_conflict_detection_enabled: Option<bool>,
    #[serde(default)]
    dhcp_server_ip_addresses: Option<Vec<String>>,
    #[serde(default)]
    dns_server_ip_addresses_override: Option<Vec<String>>,
    #[serde(default)]
    wpad_url: Option<String>,
    #[serde(default)]
    domain_name: Option<String>,
    #[serde(default)]
    gateway_ip_address_override: Option<String>,
    #[serde(default)]
    ntp_server_ip_addresses: Option<Vec<String>>,
    #[serde(default)]
    option43_value: Option<String>,
    #[serde(default)]
    pxe_configuration: Option<PxeShape>,
    #[serde(default)]
    tftp_server_address: Option<String>,
    #[serde(default)]
    time_offset_seconds: Option<i64>,
    #[serde(default)]
    wins_server_ip_addresses: Option<Vec<String>>,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ipv4Shape {
    auto_scale_enabled: bool,
    host_ip_address: String,
    prefix_length: i64,
    #[serde(default)]
    dhcp_configuration: Option<DhcpShape>,
    #[serde(default)]
    additional_host_ip_subnets: Option<Vec<String>>,
    #[serde(default)]
    nat_outbound_ip_address_configuration: Option<Vec<NatShape>>,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Dhcpv6Shape {
    ip_address_suffix_range: IpRange,
    lease_time_seconds: i64,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AssignmentShape {
    slaac_enabled: bool,
    #[serde(default)]
    dhcp_configuration: Option<Dhcpv6Shape>,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RouterAdvertisementShape {
    priority: String,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ipv6Shape {
    interface_type: String,
    client_address_assignment: AssignmentShape,
    #[serde(default)]
    dns_server_ip_addresses_override: Option<Vec<String>>,
    #[serde(default)]
    router_advertisement: Option<RouterAdvertisementShape>,
    #[serde(default)]
    host_ip_address: Option<String>,
    #[serde(default)]
    prefix_length: Option<i64>,
    #[serde(default)]
    prefix_delegation_wan_interface_id: Option<String>,
    #[serde(default)]
    additional_host_ip_subnets: Option<Vec<String>>,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GatewayShape {
    enabled: bool,
    management: String,
    name: String,
    vlan_id: i64,
    cellular_backup_enabled: bool,
    internet_access_enabled: bool,
    isolation_enabled: bool,
    ipv4_configuration: Ipv4Shape,
    #[serde(default)]
    ipv6_configuration: Option<Ipv6Shape>,
    #[serde(default)]
    mdns_forwarding_enabled: Option<bool>,
    #[serde(default)]
    zone_id: Option<String>,
    #[serde(default)]
    dhcp_guarding: Option<DhcpGuardShape>,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SwitchShape {
    enabled: bool,
    management: String,
    name: String,
    vlan_id: i64,
    cellular_backup_enabled: bool,
    device_id: String,
    isolation_enabled: bool,
    ipv4_configuration: Ipv4Shape,
    #[serde(default)]
    dhcp_guarding: Option<DhcpGuardShape>,
}

// These validation-only DTOs retain the original JSON for exact round trips.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UnmanagedShape {
    enabled: bool,
    management: String,
    name: String,
    vlan_id: i64,
    #[serde(default)]
    dhcp_guarding: Option<DhcpGuardShape>,
}

#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PxeShape {
    filename: String,
    server_ip_address: String,
}

#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase", deny_unknown_fields)]
enum NatShape {
    #[serde(rename = "AUTO")]
    Auto {
        wan_interface_id: String,
        ip_address_selection_mode: NatSelection,
    },
    #[serde(rename = "STATIC")]
    Static {
        wan_interface_id: String,
        ip_address_selectors: Vec<IpSelector>,
    },
}
#[derive(Deserialize)]
enum NatSelection {
    #[serde(rename = "MAIN")]
    Main,
    #[serde(rename = "ALL")]
    All,
}
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum IpSelector {
    #[serde(rename = "IP_ADDRESS")]
    Address { value: String },
    #[serde(rename = "IP_ADDRESS_RANGE")]
    Range { start: String, stop: String },
}

fn check_range(value: i64, min: i64, max: i64) -> Result<(), Error> {
    if value < min || value > max {
        Err(Error::Malformed(LABEL))
    } else {
        Ok(())
    }
}

fn check_len(len: usize, min: usize, max: usize) -> Result<(), Error> {
    if len < min || len > max {
        Err(Error::Malformed(LABEL))
    } else {
        Ok(())
    }
}

fn validate_common(management: &str, name: &str, vlan_id: i64) -> Result<(), Error> {
    if management.is_empty() || name.is_empty() {
        return Err(Error::Malformed(LABEL));
    }
    check_range(vlan_id, 1, 4009)
}

fn validate_dhcp(dhcp: &DhcpShape, gateway: bool) -> Result<(), Error> {
    match dhcp.mode.as_str() {
        "SERVER" => {
            let range = dhcp
                .ip_address_range
                .as_ref()
                .ok_or(Error::Malformed(LABEL))?;
            let parsed: IpRange =
                serde_json::from_value(range.clone()).map_err(|_| Error::Malformed(LABEL))?;
            if parsed.start.is_empty() || parsed.stop.is_empty() {
                return Err(Error::Malformed(LABEL));
            }
            let lease = dhcp.lease_time_seconds.ok_or(Error::Malformed(LABEL))?;
            check_range(lease, 0, MAX_LEASE_SECONDS)?;
            if gateway && dhcp.ping_conflict_detection_enabled.is_none() {
                return Err(Error::Malformed(LABEL));
            }
            if let Some(dns) = &dhcp.dns_server_ip_addresses_override {
                check_len(dns.len(), 1, 4)?;
            }
            if let Some(list) = &dhcp.ntp_server_ip_addresses {
                check_len(list.len(), 1, 2)?;
            }
            if let Some(list) = &dhcp.wins_server_ip_addresses {
                check_len(list.len(), 1, 2)?;
            }
            if let Some(offset) = dhcp.time_offset_seconds {
                check_range(offset, -86400, 86400)?;
            }
            if dhcp
                .pxe_configuration
                .as_ref()
                .is_some_and(|pxe| pxe.filename.is_empty())
            {
                return Err(Error::Malformed(LABEL));
            }
            if !gateway && dhcp.wpad_url.is_some() {
                return Err(Error::Unsupported(LABEL));
            }
        }
        "RELAY" => {
            let servers = dhcp
                .dhcp_server_ip_addresses
                .as_ref()
                .ok_or(Error::Malformed(LABEL))?;
            if servers.is_empty() {
                return Err(Error::Malformed(LABEL));
            }
        }
        _ => return Err(Error::Unsupported(LABEL)),
    }
    Ok(())
}

fn validate_ipv4(shape: &Ipv4Shape, gateway: bool) -> Result<(), Error> {
    check_range(shape.prefix_length, 8, 30)?;
    if shape.host_ip_address.is_empty() {
        return Err(Error::Malformed(LABEL));
    }
    if let Some(subnets) = &shape.additional_host_ip_subnets {
        check_len(subnets.len(), 1, 64)?;
    }
    if let Some(dhcp) = &shape.dhcp_configuration {
        validate_dhcp(dhcp, gateway)?;
    }
    if let Some(configs) = &shape.nat_outbound_ip_address_configuration {
        if !gateway || configs.is_empty() {
            return Err(Error::Unsupported(LABEL));
        }
        for config in configs {
            match config {
                NatShape::Auto {
                    wan_interface_id, ..
                } => validate_resource_id(wan_interface_id)?,
                NatShape::Static {
                    wan_interface_id,
                    ip_address_selectors,
                } => {
                    validate_resource_id(wan_interface_id)?;
                    if ip_address_selectors.is_empty() {
                        return Err(Error::Malformed(LABEL));
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_ipv6(shape: &Ipv6Shape) -> Result<(), Error> {
    if let Some(dns) = &shape.dns_server_ip_addresses_override {
        check_len(dns.len(), 1, 4)?;
    }
    match shape.interface_type.as_str() {
        "STATIC" => {
            let host = shape
                .host_ip_address
                .as_deref()
                .ok_or(Error::Malformed(LABEL))?;
            if host.is_empty() {
                return Err(Error::Malformed(LABEL));
            }
            check_range(shape.prefix_length.ok_or(Error::Malformed(LABEL))?, 64, 127)?;
        }
        "PREFIX_DELEGATION" => {
            let id = shape
                .prefix_delegation_wan_interface_id
                .as_deref()
                .ok_or(Error::Malformed(LABEL))?;
            if id.is_empty() {
                return Err(Error::Malformed(LABEL));
            }
        }
        _ => return Err(Error::Unsupported(LABEL)),
    }
    if let Some(ra) = &shape.router_advertisement {
        if !matches!(ra.priority.as_str(), "LOW" | "MEDIUM" | "HIGH") {
            return Err(Error::Unsupported(LABEL));
        }
    }
    if let Some(parsed) = &shape.client_address_assignment.dhcp_configuration {
        check_range(parsed.lease_time_seconds, 0, MAX_LEASE_SECONDS)?;
        if parsed.ip_address_suffix_range.start.is_empty()
            || parsed.ip_address_suffix_range.stop.is_empty()
        {
            return Err(Error::Malformed(LABEL));
        }
    }
    if !shape.client_address_assignment.slaac_enabled
        && shape.client_address_assignment.dhcp_configuration.is_none()
    {
        return Err(Error::Malformed(LABEL));
    }
    if let Some(subnets) = &shape.additional_host_ip_subnets {
        check_len(subnets.len(), 1, 4)?;
    }
    Ok(())
}

fn reject_any(object: &Map<String, Value>, names: &[&str]) -> Result<(), Error> {
    for name in names {
        if object.contains_key(*name) {
            return Err(Error::Unsupported(LABEL));
        }
    }
    Ok(())
}

fn reject_gateway_only_dhcp_fields(ipv4: &Value) -> Result<(), Error> {
    if let Some(dhcp) = ipv4.get("dhcpConfiguration").and_then(Value::as_object) {
        reject_any(dhcp, &GATEWAY_ONLY_DHCP_FIELDS)?;
    }
    Ok(())
}

/// A validated, site-independent `Create or update Network` body derived from
/// one bounded network-detail document. It is opaque to callers except for the
/// validated JSON body and the source resource id.
#[derive(Clone)]
pub struct NetworkUpdate {
    source_network_id: String,
    management: String,
    body: Value,
}

impl fmt::Debug for NetworkUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Deliberately prints shape metadata only, never body values.
        f.debug_struct("NetworkUpdate")
            .field("management", &self.management)
            .field("source_network_id", &self.source_network_id)
            .field("fields", &self.body.as_object().map(Map::len).unwrap_or(0))
            .finish_non_exhaustive()
    }
}

impl NetworkUpdate {
    /// Build a validated update DTO from a `Network details` JSON document.
    ///
    /// The document must be one already obtained through the bounded read
    /// transport. It must carry a valid `id`; the three documented read-only
    /// fields are stripped and the remaining shape is validated against the
    /// official GATEWAY / SWITCH / UNMANAGED update DTOs (including nested DHCP
    /// and IPv6 configurations). Unknown shapes and unsupported fields are
    /// rejected here, before any transport work. No value from the body is
    /// echoed into an error.
    pub fn from_observation(raw: &Value) -> Result<Self, Error> {
        let object = raw.as_object().ok_or(Error::Malformed(LABEL))?;
        let source_network_id = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or(Error::Malformed(LABEL))?;
        validate_resource_id(source_network_id).map_err(|_| Error::Malformed(LABEL))?;

        let mut body = object.clone();
        for field in READ_ONLY_FIELDS {
            body.remove(field);
        }

        let management = body
            .get("management")
            .and_then(Value::as_str)
            .ok_or(Error::Malformed(LABEL))?
            .to_owned();
        match management.as_str() {
            "GATEWAY" => {
                reject_any(&body, &["deviceId"])?;
                let shape: GatewayShape = serde_json::from_value(Value::Object(body.clone()))
                    .map_err(|_| Error::Malformed(LABEL))?;
                validate_common(&shape.management, &shape.name, shape.vlan_id)?;
                validate_ipv4(&shape.ipv4_configuration, true)?;
                if let Some(v6) = &shape.ipv6_configuration {
                    validate_ipv6(v6)?;
                }
            }
            "SWITCH" => {
                reject_any(&body, &GATEWAY_ONLY_TOP_FIELDS)?;
                let shape: SwitchShape = serde_json::from_value(Value::Object(body.clone()))
                    .map_err(|_| Error::Malformed(LABEL))?;
                validate_common(&shape.management, &shape.name, shape.vlan_id)?;
                validate_resource_id(&shape.device_id).map_err(|_| Error::Malformed(LABEL))?;
                if let Some(ipv4) = body.get("ipv4Configuration") {
                    reject_gateway_only_dhcp_fields(ipv4)?;
                    if let Some(object) = ipv4.as_object() {
                        reject_any(object, &["natOutboundIpAddressConfiguration"])?;
                    }
                }
                validate_ipv4(&shape.ipv4_configuration, false)?;
            }
            "UNMANAGED" => {
                let shape: UnmanagedShape = serde_json::from_value(Value::Object(body.clone()))
                    .map_err(|_| Error::Malformed(LABEL))?;
                validate_common(&shape.management, &shape.name, shape.vlan_id)?;
                reject_any(&body, &MANAGED_ONLY_TOP_FIELDS)?;
            }
            _ => return Err(Error::Unsupported(LABEL)),
        }

        if let Some(dhcp) = body
            .get("ipv4Configuration")
            .and_then(|value| value.get("dhcpConfiguration"))
            .and_then(Value::as_object)
        {
            match dhcp.get("mode").and_then(Value::as_str) {
                Some("RELAY")
                    if dhcp
                        .keys()
                        .any(|key| !matches!(key.as_str(), "mode" | "dhcpServerIpAddresses")) =>
                {
                    return Err(Error::Unsupported(LABEL));
                }
                Some("SERVER") if dhcp.contains_key("dhcpServerIpAddresses") => {
                    return Err(Error::Unsupported(LABEL));
                }
                _ => {}
            }
        }
        if let Some(v6) = body.get("ipv6Configuration").and_then(Value::as_object) {
            match v6.get("interfaceType").and_then(Value::as_str) {
                Some("STATIC") if v6.contains_key("prefixDelegationWanInterfaceId") => {
                    return Err(Error::Unsupported(LABEL));
                }
                Some("PREFIX_DELEGATION")
                    if v6.contains_key("hostIpAddress") || v6.contains_key("prefixLength") =>
                {
                    return Err(Error::Unsupported(LABEL));
                }
                _ => {}
            }
        }
        if let Some(guard) = body.get("dhcpGuarding") {
            if !guard.is_null() {
                let parsed: DhcpGuardShape =
                    serde_json::from_value(guard.clone()).map_err(|_| Error::Malformed(LABEL))?;
                if parsed.trusted_dhcp_server_ip_addresses.is_empty() {
                    return Err(Error::Malformed(LABEL));
                }
            }
        }

        Ok(Self {
            source_network_id: source_network_id.to_owned(),
            management,
            body: Value::Object(body),
        })
    }

    /// The exact JSON object to send as the request body.
    pub fn as_json(&self) -> &Value {
        &self.body
    }

    /// Resource id of the observation the body was built from. The write
    /// transport requires an explicit target id to equal this value.
    pub fn source_network_id(&self) -> &str {
        &self.source_network_id
    }

    /// Validated management discriminator (`GATEWAY`, `SWITCH`, `UNMANAGED`).
    pub fn management(&self) -> &str {
        &self.management
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn gateway() -> Value {
        json!({
            "id": "22222222-2222-4222-8222-222222222222",
            "name": "Home",
            "management": "GATEWAY",
            "vlanId": 20,
            "enabled": true,
            "default": false,
            "metadata": {"owner": "system"},
            "cellularBackupEnabled": false,
            "internetAccessEnabled": true,
            "isolationEnabled": false,
            "ipv4Configuration": {
                "autoScaleEnabled": true,
                "hostIpAddress": "192.168.1.1",
                "prefixLength": 24,
                "dhcpConfiguration": {
                    "mode": "SERVER",
                    "ipAddressRange": {"start": "192.168.1.100", "stop": "192.168.1.200"},
                    "leaseTimeSeconds": 86400,
                    "pingConflictDetectionEnabled": false,
                    "wpadUrl": "http://proxy.local/wpad.dat"
                }
            }
        })
    }

    #[test]
    fn strips_only_read_only_fields_and_preserves_valid_extras() {
        let mut raw = gateway();
        raw["mdnsForwardingEnabled"] = json!(true);
        let update = NetworkUpdate::from_observation(&raw).unwrap();
        assert!(update.as_json().get("id").is_none());
        assert!(update.as_json().get("default").is_none());
        assert!(update.as_json().get("metadata").is_none());
        assert_eq!(update.as_json()["mdnsForwardingEnabled"], true);
        let mut unsupported = raw.clone();
        unsupported["customFutureField"] = json!({"keep": 7});
        assert!(NetworkUpdate::from_observation(&unsupported).is_err());
        assert_eq!(
            update.as_json()["ipv4Configuration"]["dhcpConfiguration"]["wpadUrl"],
            "http://proxy.local/wpad.dat"
        );
        let debug = format!("{:?}", update);
        assert!(!debug.contains("proxy.local"));
        assert!(!debug.contains("customFutureField"));
    }

    #[test]
    fn rejects_unknown_and_malformed_shapes() {
        let mut unknown = gateway();
        unknown["management"] = json!("ROUTER");
        assert!(matches!(
            NetworkUpdate::from_observation(&unknown),
            Err(Error::Unsupported(_))
        ));

        let mut missing = gateway();
        missing.as_object_mut().unwrap().remove("ipv4Configuration");
        assert!(NetworkUpdate::from_observation(&missing).is_err());

        let mut bad_mode = gateway();
        bad_mode["ipv4Configuration"]["dhcpConfiguration"]["mode"] = json!("CLIENT");
        assert!(matches!(
            NetworkUpdate::from_observation(&bad_mode),
            Err(Error::Unsupported(_))
        ));
    }
}
