/** Actions whose id doesn't read well by rule ("run_command" → "Ran a command"). */
const ACTION_NAMES: Record<string, string> = {
  login: "Signed in",
  login_success: "Signed in",
  login_failed: "Sign-in failed",
  login_rate_limited: "Sign-in blocked",
  logout: "Signed out",
  oidc_login_success: "Signed in with SSO",
  oidc_provisioning_denied: "SSO account refused",
  first_account_setup: "Created the first account",
  twofa_enabled: "Turned on two-factor",
  twofa_disabled: "Turned off two-factor",
  identity_link: "Linked an SSO account",
  identity_unlink: "Unlinked an SSO account",
  user_set_username: "Changed a username",
  user_set_role: "Changed a role",
  user_set_password: "Reset a password",
  user_set_display_name: "Changed a display name",
  user_set_display_icon: "Changed an avatar",
  run_command: "Ran a command",
  control_command: "Sent a command",
  run_script: "Ran a script",
  remote_script: "Ran a script",
  remote_script_bulk: "Ran a script on several devices",
  power_action: "Used a power action",
  wake_on_lan: "Woke a device",
  terminal_session: "Used the terminal",
  software_collect: "Refreshed installed software",
  toggle_app_block_rule: "Switched an app block rule",
  update_network_policy: "Changed internet access",
  update_internet_policy: "Changed internet access",
  set_agent_internet_blocked: "Changed internet access",
  set_agent_icon: "Changed a device icon",
  set_agent_auto_update_global: "Changed automatic updates",
  set_agent_auto_update_override: "Changed a device’s updates",
  clear_agent_auto_update_override: "Reset a device’s updates",
  agent_update_now: "Updated an agent",
  agents_delete: "Deleted devices",
  clear_agent_history: "Cleared device history",
  set_retention_global: "Changed retention",
  set_retention_agent: "Changed a device’s retention",
  clear_retention_agent: "Reset a device’s retention",
  set_url_category_enabled: "Switched a URL category",
  set_url_categorization_settings: "Changed URL categories",
  url_categorization_update_now: "Updated URL categories",
  url_categorization_recalc_url_visits: "Recategorised URL visits",
  url_categorization_recalc_url_sessions: "Recategorised URL sessions",
  url_custom_category_members_put: "Changed a custom category",
  url_category_override_upsert: "Saved a URL override",
  scheduled_script_trigger: "Ran a scheduled script",
  module_disable_request: "Turned off a module",
  "notifications.test": "Sent a test notification",
  recall_settings_global: "Changed Recall settings",
  recall_settings_agent: "Changed a device’s Recall settings",
  recall_settings_agent_clear: "Reset a device’s Recall settings",
  recall_search: "Searched Recall",
  recall_replay: "Replayed Recall",
  recall_day_view: "Viewed Recall",
  agent_credential_issue: "Issued an agent credential",
  agent_enrollment_claim_create: "Device asked to join",
  agent_enrollment_claim_approve: "Approved a device",
  agent_enrollment_claim_auto_approve: "Approved a device automatically",
  agent_enrollment_claim_reject: "Rejected a device",
  agent_pairing_code_revoke_all: "Revoked all pairing codes",
  view_agent_logs: "Viewed agent logs",
  view_keys: "Viewed keystrokes",
  view_urls: "Viewed URLs",
  view_alert_rule_events: "Viewed alerts",
  network_action: "Changed the network",
  network_local_dns_setup: "Set up local DNS",
  network_agent_enroll: "Enrolled an agent device",
};

/** The verb an id starts or ends with, in the past tense. */
const VERBS: Record<string, string> = {
  add: "Added",
  apply: "Applied",
  approve: "Approved",
  authorize: "Authorised",
  authorized: "Authorised",
  clear: "Cleared",
  connect: "Connected",
  consumed: "Used",
  create: "Created",
  created: "Created",
  delete: "Deleted",
  detached: "Detached",
  disable: "Turned off",
  enable: "Turned on",
  end: "Ended",
  ended: "Ended",
  issue: "Issued",
  issued: "Issued",
  merge: "Merged",
  patch: "Changed",
  publish: "Published",
  read: "Viewed",
  registered: "Registered",
  reject: "Rejected",
  remove: "Removed",
  replace: "Replaced",
  request: "Requested",
  requested: "Requested",
  revoke: "Revoked",
  revoked: "Revoked",
  rollback: "Rolled back",
  rotate: "Rotated",
  run: "Ran",
  save: "Saved",
  saved: "Saved",
  separate: "Separated",
  set: "Set",
  sync: "Synced",
  toggle: "Switched",
  update: "Changed",
  changed: "Changed",
  verify: "Checked",
  view: "Viewed",
};

const ACRONYMS: Record<string, string> = {
  api: "API",
  byod: "BYOD",
  dns: "DNS",
  id: "ID",
  ip: "IP",
  url: "URL",
  urls: "URLs",
};

const capitalize = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

/** Words of a machine name: "cmd_type" → "Cmd type", "ListDir" → "List dir", "dns_check" → "DNS check". */
export function humanizeName(name: string): string {
  const words = name
    .replace(/([a-z])([A-Z])/g, "$1 $2")
    .split(/[\s_.]+/)
    .filter(Boolean)
    .map((word) => ACRONYMS[word.toLowerCase()] ?? word.toLowerCase());
  return capitalize(words.join(" "));
}

/** A recorded action id as a person would say it: "network_policy_publish" → "Published policy". */
export function formatAuditAction(action: string): string {
  const known = ACTION_NAMES[action];
  if (known) return known;
  const words = action.split(/[_.]/).filter(Boolean);
  // Household actions all carry this prefix, so it says nothing.
  if (words.length > 2 && words[0] === "network") words.shift();
  const last = words[words.length - 1] ?? "";
  if (words.length > 1 && VERBS[last]) return sentence(VERBS[last], words.slice(0, -1));
  if (words.length > 1 && VERBS[words[0]]) return sentence(VERBS[words[0]], words.slice(1));
  return humanizeName(action);
}

function sentence(verb: string, words: string[]): string {
  const object = humanizeName(words.join(" "));
  // Keep acronyms ("DNS cache") as they are; only the sentence's first word is capitalised.
  return `${verb} ${/^[A-Z][a-z]/.test(object) ? object.charAt(0).toLowerCase() + object.slice(1) : object}`;
}

const COMMAND_NAMES: Record<string, string> = {
  CollectSoftware: "Refresh software",
  CopyPath: "Copy file",
  DeletePath: "Delete file",
  ListDir: "Open folder",
  LockHost: "Lock",
  Mkdir: "New folder",
  Notify: "Show a message",
  ReadFile: "Download file",
  RenamePath: "Rename file",
  RequestInfo: "Refresh device info",
  RestartHost: "Restart",
  ShutdownHost: "Shut down",
  WriteFileChunk: "Upload file",
};

export const formatAuditCommand = (command: string): string =>
  COMMAND_NAMES[command] ?? humanizeName(command);

export type AuditTone = "ok" | "failed" | "rejected";

export function auditTone(status: string): AuditTone {
  const key = status.toLowerCase();
  if (key === "ok") return "ok";
  return key === "rejected" ? "rejected" : "failed";
}

/** Who the server names when nobody pressed anything: a device's agent, or a DNS or proxy gateway. */
const AUTOMATIC_ACTORS = new Set(["agent", "network_gateway", "system"]);

/**
 * Rows that only show the system doing its work, and page views. They bury what people did, so the log
 * hides them until asked. Something that went wrong always shows.
 */
export function isSystemActivity(row: { action: string; actor: string; status: string }): boolean {
  if (row.action.startsWith("view_")) return true;
  return (
    AUTOMATIC_ACTORS.has(row.actor.toLowerCase()) && !/^(error|failed|rejected)$/i.test(row.status)
  );
}
