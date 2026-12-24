//! Dashboard addresses placed in alert messages. They must match the dashboard's own routes.

use uuid::Uuid;

/// Device page and its activity view at `at_iso`. The dashboard resolves `agent:<id>` to the device.
pub(crate) fn agent_links(base: &str, agent_id: Uuid, at_iso: &str) -> (String, String) {
    let device = format!("{}/devices/agent:{agent_id}", base.trim_end_matches('/'));
    let at = urlencoding::encode(at_iso);
    let activity = format!("{device}/agent?tab=activity&at={at}");
    (device, activity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_device_and_activity_links() {
        let id = Uuid::nil();
        let (device, activity) = agent_links("https://v.example/", id, "2026-01-02T03:04:05+00:00");
        assert_eq!(device, format!("https://v.example/devices/agent:{id}"));
        assert_eq!(
            activity,
            format!("{device}/agent?tab=activity&at=2026-01-02T03%3A04%3A05%2B00%3A00")
        );
    }
}
