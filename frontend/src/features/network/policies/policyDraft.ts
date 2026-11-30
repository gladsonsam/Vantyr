import type {
  NetworkPolicyDraft,
  NetworkPolicyException,
  NetworkPolicyEffect,
  NetworkPolicyRule,
} from "@/api/types/network";

/**
 * Editor model for composing a new policy revision. It mirrors the server's schema checks
 * (server/src/network/policy_dto.rs) so mistakes show up inline before publishing. The server is the
 * authority and re-validates everything.
 */

export const LIMITS = {
  maxRules: 256,
  maxRulesPerProfile: 128,
  maxProfiles: 32,
  maxAssignedDevices: 256,
  maxIdLen: 64,
  maxReasonLen: 200,
  maxDomainLen: 253,
  maxPolicyBytes: 64 * 1024,
  maxStaleSecs: 30 * 24 * 60 * 60,
  maxEventRetentionSecs: 30 * 24 * 60 * 60,
} as const;

export type SupportedMatcherKind =
  "domain_suffix" | "host_exact" | "http_path_prefix" | "http_path_exact";

/** The two kinds that match one host plus a request path. HTTP only: they never match a DNS lookup. */
export const isPathKind = (kind: SupportedMatcherKind) =>
  kind === "http_path_prefix" || kind === "http_path_exact";

export const MATCHER_LABEL: Record<SupportedMatcherKind, string> = {
  domain_suffix: "Domain and subdomains",
  host_exact: "Exact host",
  http_path_prefix: "Pages under a path",
  http_path_exact: "One exact page",
};

export interface EditorRule {
  /** Stable key and the rule id sent to the server (unique within the policy). */
  id: string;
  kind: SupportedMatcherKind;
  /** The domain or host, or for the path kinds the path (starting with `/`, never a query). */
  value: string;
  /** The host for the path kinds; empty otherwise. */
  host: string;
  effect: NetworkPolicyEffect;
  reason: string;
  /** Kept as-is when started from the runtime view; the editor cannot change it yet. */
  schedule: NetworkPolicyRule["schedule"];
}

export interface EditorProfile {
  key: string;
  /** Device profile id: ASCII letters, digits, `-`, `_`, `.` only. */
  profileId: string;
  rules: EditorRule[];
}

/** Which device uses which profile. `null` in the editor means the revision does not manage it. */
export interface EditorAssignments {
  /** Device id -> profile name. A device that is not listed uses the fallback. */
  byDevice: Record<string, string>;
  /** Names an existing profile with no allow rules; empty until chosen. */
  fallback: string;
}

/** Permanent rules for one person. They apply only while that person is verified on an assigned device. */
export interface EditorPerson {
  key: string;
  personId: string;
  rules: EditorRule[];
}

export interface EditorState {
  baseline: EditorRule[];
  personRules: EditorPerson[];
  /**
   * Whether `person_rules` is present on the wire. Present-but-empty (`{}`) is how permanent person rules
   * are cleared once the head has any; omitting it then is a 409.
   */
  personRulesPresent: boolean;
  /** Temporary approvals, carried exactly as fetched and in order. Never edited here. */
  exceptions: NetworkPolicyException[] | undefined;
  profiles: EditorProfile[];
  assignments: EditorAssignments | null;
  timezone: string;
  staleAfterMinutes: number;
  eventRetentionDays: number;
}

export function emptyEditor(timezone: string): EditorState {
  return {
    baseline: [],
    personRules: [],
    personRulesPresent: false,
    exceptions: undefined,
    profiles: [],
    assignments: null,
    timezone,
    staleAfterMinutes: 60,
    eventRetentionDays: 14,
  };
}

let counter = 0;
export function newRuleId(prefix: string): string {
  counter += 1;
  return `${prefix}-${Date.now().toString(36)}${counter.toString(36)}`;
}

export function newRule(prefix: string, effect: NetworkPolicyEffect): EditorRule {
  return {
    id: newRuleId(prefix),
    kind: "domain_suffix",
    value: "",
    host: "",
    effect,
    reason: "",
    schedule: null,
  };
}

// ── Validation ──────────────────────────────────────────────────────────────

const hasControl = (s: string) =>
  [...s].some((ch) => {
    const code = ch.charCodeAt(0);
    return code <= 0x1f || code === 0x7f;
  });
const hasSpace = (s: string) => /\s/.test(s);
const utf8Len = (s: string) => new TextEncoder().encode(s).length;

/** A request path as the server stores it: one `/`-led, query-free, encoded path of at most 2048 bytes. */
export function pathError(raw: string): string | null {
  if (raw.length === 0) return "Enter a path, such as /watch.";
  if (utf8Len(raw) > 2048) return "At most 2048 characters.";
  if (!raw.startsWith("/") || raw.startsWith("//")) return "Start with a single /.";
  if (hasSpace(raw) || hasControl(raw) || /[?#\\]/.test(raw)) {
    return "No spaces, ?, # or backslashes. The query is never matched.";
  }
  if (/%(?![0-9A-Fa-f]{2})/.test(raw)) return "A % must be followed by two hex digits.";
  return null;
}

export function domainError(raw: string): string | null {
  const v = raw;
  if (v.length === 0) return "Enter a domain.";
  if (v.length > LIMITS.maxDomainLen) return `At most ${LIMITS.maxDomainLen} characters.`;
  if (hasSpace(v) || hasControl(v)) return "No spaces or control characters.";
  if (v.startsWith(".") || v.endsWith(".")) return "No leading or trailing dot.";
  for (const label of v.split(".")) {
    if (label.length === 0) return "Empty label (two dots in a row).";
    if (label.length > 63) return "Each label is at most 63 characters.";
    if (!/^[A-Za-z0-9-]+$/.test(label))
      return "Letters, digits and hyphens only (no wildcards or ports).";
    if (label.startsWith("-") || label.endsWith("-"))
      return "A label cannot start or end with a hyphen.";
  }
  return null;
}

function reasonError(reason: string): string | null {
  if (utf8Len(reason) > LIMITS.maxReasonLen)
    return `Reason is at most ${LIMITS.maxReasonLen} bytes.`;
  if (hasControl(reason)) return "Reason cannot contain control characters.";
  return null;
}

function profileIdError(id: string): string | null {
  if (id.length === 0) return "Enter a profile id.";
  if (id.length > LIMITS.maxIdLen) return `At most ${LIMITS.maxIdLen} characters.`;
  if (!/^[A-Za-z0-9._-]+$/.test(id)) return "Letters, digits, '-', '_' and '.' only.";
  return null;
}

function timezoneError(tz: string): string | null {
  if (tz.length === 0) return "Enter an IANA timezone.";
  if (tz.length > 64) return "At most 64 characters.";
  try {
    new Intl.DateTimeFormat("en", { timeZone: tz });
    return null;
  } catch {
    return "Not a known IANA timezone (for example Europe/London).";
  }
}

export interface EditorIssues {
  /** Problems with the device assignments, as plain sentences. */
  assignments: string[];
  /** Per rule id. */
  rules: Record<string, string>;
  /** Per profile key. */
  profiles: Record<string, string>;
  /** Per person key. */
  persons: Record<string, string>;
  settings: { timezone?: string; stale?: string; retention?: string };
  /** Whole-policy problems. */
  policy: string[];
}

export function validateEditor(state: EditorState): EditorIssues {
  const issues: EditorIssues = {
    assignments: [],
    rules: {},
    profiles: {},
    persons: {},
    settings: {},
    policy: [],
  };
  const seen = new Set<string>();
  const checkRule = (rule: EditorRule, denyOnly: boolean) => {
    const message =
      (seen.has(rule.id) ? "Duplicate rule id." : null) ??
      (rule.id.length > LIMITS.maxIdLen || hasSpace(rule.id) ? "Invalid rule id." : null) ??
      (denyOnly && rule.effect === "allow" ? "The baseline may only contain deny rules." : null) ??
      (isPathKind(rule.kind) ? domainError(rule.host) : domainError(rule.value)) ??
      (isPathKind(rule.kind) ? pathError(rule.value) : null) ??
      reasonError(rule.reason);
    seen.add(rule.id);
    if (message) issues.rules[rule.id] = message;
  };
  state.baseline.forEach((r) => checkRule(r, true));
  const personIds = new Set<string>();
  for (const person of state.personRules) {
    const message =
      (person.personId === "" ? "Choose a person for these rules." : null) ??
      (personIds.has(person.personId) ? "A person can only have one set of rules." : null) ??
      (person.rules.length > LIMITS.maxRulesPerProfile
        ? `At most ${LIMITS.maxRulesPerProfile} rules per person.`
        : null);
    personIds.add(person.personId);
    if (message) issues.persons[person.key] = message;
    person.rules.forEach((r) => checkRule(r, false));
  }
  const profileIds = new Set<string>();
  for (const profile of state.profiles) {
    const message =
      profileIdError(profile.profileId) ??
      (profileIds.has(profile.profileId) ? "Profile ids must be unique." : null) ??
      (profile.rules.length > LIMITS.maxRulesPerProfile
        ? `At most ${LIMITS.maxRulesPerProfile} rules per profile.`
        : null);
    profileIds.add(profile.profileId);
    if (message) issues.profiles[profile.key] = message;
    profile.rules.forEach((r) => checkRule(r, false));
  }
  issues.assignments = assignmentIssues(state);
  const total = countRules(state);
  if (total === 0) issues.policy.push("Add at least one rule.");
  if (total > LIMITS.maxRules) issues.policy.push(`At most ${LIMITS.maxRules} rules in total.`);
  if (state.profiles.length > LIMITS.maxProfiles) {
    issues.policy.push(`At most ${LIMITS.maxProfiles} device profiles.`);
  }
  const tz = timezoneError(state.timezone);
  if (tz) issues.settings.timezone = tz;
  const staleSecs = state.staleAfterMinutes * 60;
  if (
    !Number.isInteger(state.staleAfterMinutes) ||
    staleSecs < 60 ||
    staleSecs > LIMITS.maxStaleSecs
  ) {
    issues.settings.stale = "Whole minutes, between 1 and 43200 (30 days).";
  }
  if (
    !Number.isInteger(state.eventRetentionDays) ||
    state.eventRetentionDays < 1 ||
    state.eventRetentionDays * 86400 > LIMITS.maxEventRetentionSecs
  ) {
    issues.settings.retention = "Whole days, between 1 and 30.";
  }
  if (
    Object.keys(issues.rules).length === 0 &&
    Object.keys(issues.profiles).length === 0 &&
    Object.keys(issues.persons).length === 0 &&
    issues.assignments.length === 0 &&
    issues.policy.length === 0
  ) {
    const size = utf8Len(JSON.stringify(toDraft(state)));
    if (size > LIMITS.maxPolicyBytes) issues.policy.push("The policy would exceed 64 KiB.");
  }
  return issues;
}

/** A flat, ordered list of problems for the summary under the form. */
export function issueList(issues: EditorIssues): string[] {
  return [
    ...issues.policy,
    ...issues.assignments,
    ...Object.values(issues.persons),
    ...Object.values(issues.profiles),
    ...Object.values(issues.rules),
    ...Object.values(issues.settings).filter((m): m is string => Boolean(m)),
  ];
}

/** Ids come from the household's own inventory, so only an obviously bad one is caught here. */
const MAX_ID_TEXT = 64;
const NIL_ID = "00000000-0000-0000-0000-000000000000";

/**
 * The server's checks on the assignment map, so a bad map is explained before publishing: the fallback
 * must exist and may hold no allow rules, every named profile must exist, device ids are real ids, and
 * there are at most 256. Whether a device still exists in the household is checked by the server (and
 * shown by the editor from inventory).
 */
function assignmentIssues(state: EditorState): string[] {
  const a = state.assignments;
  if (!a) return [];
  const problems: string[] = [];
  const byName = new Map(state.profiles.map((p) => [p.profileId, p]));
  const fallback = byName.get(a.fallback);
  if (a.fallback === "") problems.push("Choose the profile for devices that are not assigned.");
  else if (!fallback) problems.push(`The fallback profile “${a.fallback}” does not exist.`);
  else if (fallback.rules.some((r) => r.effect === "allow")) {
    problems.push(`The fallback profile “${a.fallback}” must not contain allow rules.`);
  }
  const entries = Object.entries(a.byDevice);
  if (entries.length > LIMITS.maxAssignedDevices) {
    problems.push(`At most ${LIMITS.maxAssignedDevices} devices can be assigned.`);
  }
  for (const [device, name] of entries) {
    if (device === "" || device === NIL_ID || device.length > MAX_ID_TEXT) {
      problems.push(`“${device.slice(0, 12)}…” is not a valid device id.`);
    } else if (!byName.has(name)) {
      problems.push(`A device is assigned to “${name}”, which is not a profile.`);
    }
  }
  return problems;
}

/** The first problem with one rule on its own (no duplicate-id check), or null. For forms outside the composer. */
export function ruleIssue(rule: EditorRule): string | null {
  return (
    (rule.id.length > LIMITS.maxIdLen || hasSpace(rule.id) ? "Invalid rule id." : null) ??
    (isPathKind(rule.kind) ? domainError(rule.host) : domainError(rule.value)) ??
    (isPathKind(rule.kind) ? pathError(rule.value) : null) ??
    reasonError(rule.reason)
  );
}

export function countRules(state: EditorState): number {
  return (
    state.baseline.length +
    state.profiles.reduce((n, p) => n + p.rules.length, 0) +
    state.personRules.reduce((n, p) => n + p.rules.length, 0)
  );
}

// ── Payload ─────────────────────────────────────────────────────────────────

function toMatcher(rule: EditorRule): NetworkPolicyRule["matcher"] {
  switch (rule.kind) {
    case "host_exact":
      return { host_exact: rule.value };
    case "http_path_exact":
      return { http_path_exact: { host: rule.host, path: rule.value } };
    case "http_path_prefix":
      return { http_path_prefix: { host: rule.host, path: rule.value } };
    default:
      return { domain_suffix: rule.value };
  }
}

export function toApiRule(rule: EditorRule): NetworkPolicyRule {
  return {
    id: rule.id,
    effect: rule.effect,
    matcher: toMatcher(rule),
    schedule: rule.schedule,
    reason: rule.reason,
  };
}

export function toDraft(state: EditorState, expectedRevision?: number): NetworkPolicyDraft {
  return {
    baseline: state.baseline.map(toApiRule),
    device_profiles: Object.fromEntries(
      state.profiles.map((p) => [p.profileId, p.rules.map(toApiRule)]),
    ),
    // Present only when the head has permanent person rules or some are being added: omitted and `{}` differ.
    ...(state.personRulesPresent || state.personRules.length > 0
      ? {
          person_rules: Object.fromEntries(
            state.personRules.map((p) => [p.personId, p.rules.map(toApiRule)]),
          ),
        }
      : {}),
    // Approvals exactly as fetched and in order; the server refuses any change to them here.
    ...(state.exceptions !== undefined ? { exceptions: structuredClone(state.exceptions) } : {}),
    ...(state.assignments
      ? {
          device_profile_assignments: {
            by_device: { ...state.assignments.byDevice },
            fallback_profile: state.assignments.fallback,
          },
        }
      : {}),
    default_effect: "deny",
    timezone: state.timezone,
    stale_after_secs: Math.round(state.staleAfterMinutes * 60),
    event_retention_secs: Math.round(state.eventRetentionDays * 86400),
    ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
  };
}

export function draftSizeBytes(state: EditorState): number {
  return utf8Len(JSON.stringify(toDraft(state)));
}

// ── Starting point from a stored revision ───────────────────────────────────

function fromApiRule(rule: NetworkPolicyRule): EditorRule | null {
  const m = rule.matcher;
  if (typeof m !== "object") return null;
  const base = { id: rule.id, effect: rule.effect, reason: rule.reason, schedule: rule.schedule };
  if ("domain_suffix" in m) {
    return { ...base, kind: "domain_suffix", value: m.domain_suffix, host: "" };
  }
  if ("host_exact" in m) return { ...base, kind: "host_exact", value: m.host_exact, host: "" };
  if ("http_path_exact" in m) {
    return {
      ...base,
      kind: "http_path_exact",
      value: m.http_path_exact.path,
      host: m.http_path_exact.host,
    };
  }
  if ("http_path_prefix" in m) {
    return {
      ...base,
      kind: "http_path_prefix",
      value: m.http_path_prefix.path,
      host: m.http_path_prefix.host,
    };
  }
  return null;
}

/** Editor state for a draft built by `policyToDraft` (content only; no revision metadata). */
export function editorFromDraft(draft: NetworkPolicyDraft): EditorState {
  const rules = (list: NetworkPolicyRule[]) =>
    list.map(fromApiRule).filter((r): r is EditorRule => r !== null);
  return {
    baseline: rules(draft.baseline),
    personRules: Object.entries(draft.person_rules ?? {}).map(([personId, list]) => ({
      key: newRuleId("person"),
      personId,
      rules: rules(list),
    })),
    personRulesPresent: draft.person_rules !== undefined,
    exceptions: draft.exceptions ? structuredClone(draft.exceptions) : undefined,
    profiles: Object.entries(draft.device_profiles).map(([profileId, list]) => ({
      key: newRuleId("profile"),
      profileId,
      rules: rules(list),
    })),
    assignments: draft.device_profile_assignments
      ? {
          byDevice: { ...draft.device_profile_assignments.by_device },
          fallback: draft.device_profile_assignments.fallback_profile,
        }
      : null,
    timezone: draft.timezone,
    staleAfterMinutes: draft.stale_after_secs / 60,
    eventRetentionDays: draft.event_retention_secs / 86400,
  };
}

// ── Revision helpers ────────────────────────────────────────────────────────

export const CONFLICT_MESSAGE = "Someone published a newer revision; review it and try again.";

export const shortHash = (sha: string) => sha.slice(0, 8);

export function formatBytes(n: number): string {
  return n < 1024 ? `${n} B` : `${(n / 1024).toFixed(1)} KiB`;
}
