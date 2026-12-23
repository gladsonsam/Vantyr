//! The machine's identity as one PowerShell script prints it (Windows).

use super::HardwareIdentity;

/// One PowerShell start for everything: each one costs a noticeable burst of CPU and disk.
#[cfg(windows)]
pub(super) const SCRIPT: &str = "\
$c = Get-CimInstance Win32_ComputerSystem | Select-Object -First 1 DNSHostName,Name,Model,Manufacturer; \
$b = Get-CimInstance Win32_BIOS | Select-Object -First 1 SerialNumber; \
$m = Get-CimInstance Win32_BaseBoard | Select-Object -First 1 Product,Manufacturer; \
@{computer=$c; bios=$b; board=$m} | ConvertTo-Json -Compress -Depth 3";

/// Read the output of [`SCRIPT`], and whether it is complete enough to keep.
pub(super) fn parse(raw: &[u8]) -> Option<(HardwareIdentity, bool)> {
    // Windows PowerShell writes the console's code page, so a non-ASCII name may not be
    // UTF-8. Only that value is left out, not the rest.
    let value: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(raw)).ok()?;
    let text = |class: &str, property: &str| {
        value[class][property]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains(char::REPLACEMENT_CHARACTER))
            .map(str::to_owned)
    };
    let identity = HardwareIdentity {
        hostname: text("computer", "DNSHostName").or_else(|| text("computer", "Name")),
        system_model: text("computer", "Model"),
        system_manufacturer: text("computer", "Manufacturer"),
        system_serial: text("bios", "SerialNumber"),
        motherboard_model: text("board", "Product"),
        motherboard_manufacturer: text("board", "Manufacturer"),
    };
    // Virtual machines often have no board.
    let complete = value["computer"].is_object() && value["bios"].is_object();
    Some((identity, complete))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_class_and_prefers_the_dns_name() {
        let (id, complete) = parse(
            br#"{"computer":{"DNSHostName":"Desk","Name":"DESK","Model":" X1 ","Manufacturer":"Acme"},
                "bios":{"SerialNumber":"42"},"board":{"Product":"B1","Manufacturer":"Boards"}}"#,
        )
        .unwrap();
        assert!(complete);
        assert_eq!(id.hostname.as_deref(), Some("Desk"));
        assert_eq!(id.system_model.as_deref(), Some("X1"));
        assert_eq!(id.system_serial.as_deref(), Some("42"));
        assert_eq!(id.motherboard_model.as_deref(), Some("B1"));
        assert_eq!(id.motherboard_manufacturer.as_deref(), Some("Boards"));
    }

    #[test]
    fn missing_classes_and_unreadable_names_are_left_out() {
        let raw = b"{\"computer\":{\"Name\":\"DESK\",\"Model\":\"T\x82cnica\"},\"bios\":null,\"board\":null}";
        let (id, complete) = parse(raw).unwrap();
        assert!(!complete);
        assert_eq!(id.hostname.as_deref(), Some("DESK"));
        assert_eq!(id.system_model, None);
        assert_eq!(id.system_serial, None);
        assert!(parse(b"").is_none());
    }
}
