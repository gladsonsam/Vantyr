//! Telling the person at a device from the accounts Windows itself runs as.

use serde_json::Value;

/// The SYSTEM service of an older agent reports itself as `COMPUTER$`.
pub fn is_machine_account(name: &str) -> bool {
    let account = name.trim().rsplit('\\').next().unwrap_or("");
    account.ends_with('$')
        || ["SYSTEM", "LOCAL SERVICE", "NETWORK SERVICE"]
            .iter()
            .any(|service| account.eq_ignore_ascii_case(service))
}

/// Drop machine accounts from an agent event or stored `agent_info`. `current_user` becomes
/// `""`, which is how an agent says that nobody is signed in; `user` is removed.
pub fn hide_machine_accounts(event: &mut Value) {
    let Some(fields) = event.as_object_mut() else {
        return;
    };
    let machine = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .is_some_and(is_machine_account)
    };
    if machine(fields.get("current_user")) {
        fields.insert("current_user".into(), "".into());
    }
    if machine(fields.get("user")) {
        fields.remove("user");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn machine_accounts_are_nobody_and_people_are_kept() {
        for name in [
            "KITCHEN-PC$",
            "WORKGROUP\\KITCHEN-PC$",
            "SYSTEM",
            "NT AUTHORITY\\SYSTEM",
            "nt authority\\local service",
        ] {
            assert!(is_machine_account(name), "{name}");
        }
        for name in ["", "alice", "KITCHEN-PC\\alice", "SYSTEM\\alice", "ca$h"] {
            assert!(!is_machine_account(name), "{name}");
        }
        let mut event = json!({"current_user": "PC$", "user": "PC$", "title": "kept$"});
        hide_machine_accounts(&mut event);
        assert_eq!(event, json!({"current_user": "", "title": "kept$"}));
        let mut event = json!({"current_user": "PC\\alice", "user": "alice"});
        let before = event.clone();
        hide_machine_accounts(&mut event);
        assert_eq!(event, before);
    }
}
