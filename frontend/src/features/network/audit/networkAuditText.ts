import type { NetworkAuditRow } from "@/api/types";
import { auditTone, formatAuditAction } from "@/features/logs/auditActions";
import { auditFacts } from "@/features/logs/auditDetail";
import type { HouseholdNames } from "@/features/network/components/useHouseholdNames";

/** Every change to a household, as a person would say it. Also the choices in the action filter. */
const ACTIONS: Record<string, string> = {
  network_agent_enroll: "Added a Vantyr device",
  network_alert_binding_create: "Turned on notifications",
  network_alert_binding_disable: "Turned off notifications",
  network_alert_rule_create: "Added an alert",
  network_alert_rule_delete: "Deleted an alert",
  network_alert_rule_update: "Changed an alert",
  network_assignment_create: "Gave a device to a person",
  network_assignment_delete: "Took a device from a person",
  network_assignment_update: "Changed who has a device",
  network_bootstrap: "Set up the network",
  network_byod_device_ended: "Removed a personal device",
  network_byod_device_registered: "Added a personal device",
  network_connection_create: "Added a network connection",
  network_connection_delete: "Deleted a network connection",
  network_connection_update: "Changed a network connection",
  network_controller_apply: "Changed router settings",
  network_controller_connect: "Connected a router",
  network_controller_credential_replace: "Changed the router key",
  network_controller_remove: "Removed a router",
  network_controller_rollback: "Undid router settings",
  network_controller_sites_select: "Chose a router location",
  network_controller_verify: "Checked the router",
  network_device_create: "Added a device",
  network_device_delete: "Deleted a device",
  network_device_enroll: "Set up a device",
  network_device_enrollment_authorized: "Approved a device",
  network_device_update: "Changed a device",
  network_dns_cache_clear_request: "Cleared the DNS cache",
  network_dns_intent_saved: "Changed DNS servers",
  network_dns_management_patch: "Changed DNS settings",
  network_dns_refresh_request: "Refreshed the block lists",
  network_enrollment_grant_consumed: "Used a setup link",
  network_enrollment_grant_issued: "Created a setup link",
  network_family_member_access: "Changed family access",
  network_family_portal_settings: "Changed the family page",
  network_gateway_create: "Added a gateway",
  network_gateway_credential_issue: "Created a gateway token",
  network_gateway_credential_revoke: "Revoked a gateway token",
  network_gateway_credential_rotate: "Replaced a gateway token",
  network_gateway_desired_policy_set: "Assigned a policy to a gateway",
  network_gateway_revoke: "Revoked a gateway",
  network_gateway_update: "Changed a gateway",
  network_grant_create: "Gave access",
  network_grant_revoke: "Removed access",
  network_grant_set: "Gave access",
  network_household_create: "Created the household",
  network_household_update: "Renamed the household",
  network_local_dns_setup: "Set up local DNS",
  network_person_create: "Added a person",
  network_person_delete: "Deleted a person",
  network_person_update: "Changed a person",
  network_policy_approval_created: "Added a temporary approval",
  network_policy_approval_refs_detached: "Removed temporary approvals",
  network_policy_approval_revoked: "Revoked a temporary approval",
  network_policy_disable_device_profiles: "Stopped assigning devices",
  network_policy_publish: "Saved a policy",
  network_policy_rollback: "Rolled back a policy",
  network_principal_binding_revoked: "Unlinked an account",
  network_principal_binding_set: "Linked an account",
  network_proxy_credential_issue: "Added a proxy sign-in",
  network_proxy_credential_revoke: "Revoked a proxy sign-in",
  network_proxy_credentials_revoke_all_for_person: "Revoked a person’s proxy sign-ins",
  network_proxy_session_end: "Signed someone out of the proxy",
  network_setup_grant_consume: "Used a setup link",
  network_setup_grant_issue: "Created a setup link",
  network_verified_session_ended: "Ended a sign-in",
  network_verified_sessions_logged_out: "Signed out everywhere",
};

export const actionText = (action: string): string => ACTIONS[action] ?? formatAuditAction(action);

/**
 * The filter's choices, one per label. Two records can read the same ("Gave access"); the one
 * that is in the list wins, so picking it always finds something.
 */
export function actionChoices(seen: string[]): { value: string; label: string }[] {
  const byLabel = new Map<string, string>();
  for (const value of [...Object.keys(ACTIONS), ...seen]) byLabel.set(actionText(value), value);
  return [...byLabel]
    .map(([label, value]) => ({ value, label }))
    .sort((a, b) => a.label.localeCompare(b.label));
}

const ACCESS: Record<string, string> = {
  network_admin: "Administrator",
  network_events: "Activity",
  network_enroll: "Device setup",
};

/** What the change was about, in names. Ids nobody can read stay in the details. */
export function rowFacts(row: NetworkAuditRow, names: HouseholdNames): string[] {
  const facts = auditFacts(row.status, row.detail);
  if (auditTone(row.status) !== "ok") return facts;
  const { revision, source_revision, device_id, person_id, grant_name } = row.detail;
  const named = [
    typeof grant_name === "string" ? (ACCESS[grant_name] ?? grant_name) : "",
    typeof person_id === "string" ? names.person(person_id, "") : "",
    typeof device_id === "string" ? names.device(device_id, "") : "",
    typeof source_revision === "number" ? `To revision ${source_revision}` : "",
    typeof revision === "number" ? `Revision ${revision}` : "",
  ];
  return [...new Set([...facts, ...named])].filter(Boolean).slice(0, 2);
}
