import type { AgentGroupMembership, AppBlockRule, InternetBlockRule } from "@/api/types";

export type RuleScopeKind = "agent" | "group" | "all";

/** The one scope a listed rule reads as: the summarised kind, else the first scope row, else this device. */
export function resolvedScopeKind(rule: AppBlockRule): RuleScopeKind {
  const kind = rule.scope_kind ?? rule.scopes?.[0]?.kind ?? "agent";
  return kind === "all" || kind === "group" ? kind : "agent";
}

export function scopeLabel(kind: RuleScopeKind): string {
  if (kind === "all") return "All devices";
  if (kind === "group") return "Group";
  return "This device";
}

/** A rule elsewhere that keeps a device offline, so the device's own switch can't undo it. */
export interface InternetBlocker {
  /** "“Weekend pause”", or what kind of rule it is when it can't be told. */
  rule: string;
  /** Who the rule is for. */
  appliesTo: string;
  /** The page with the rule on it. */
  to: string;
}

const INTERNET_RULES = "/rules?tab=internet-access";

/** Finds the rule behind a block the server reports as coming from `source`. */
export function internetBlocker(
  source: "all" | "group",
  rules: InternetBlockRule[],
  groups: Pick<AgentGroupMembership, "id" | "name">[],
): InternetBlocker {
  const names = new Map(groups.map((group) => [group.id, group.name]));
  for (const rule of rules) {
    // Scheduled rules are applied by the device itself; the switch only follows always-on ones.
    if (!rule.enabled || rule.schedules.length > 0) continue;
    const scope = rule.scopes.find(
      ({ kind, group_id }) =>
        kind === source && (kind === "all" || (group_id != null && names.has(group_id))),
    );
    if (!scope) continue;
    const group = scope.group_id ? names.get(scope.group_id) : undefined;
    return {
      rule: `“${rule.name || "Internet block"}”`,
      appliesTo: group ? `everything in ${group}` : "every device",
      to: `${INTERNET_RULES}&rule=${rule.id}`,
    };
  }
  return source === "all"
    ? { rule: "a rule for all devices", appliesTo: "every device", to: INTERNET_RULES }
    : { rule: "a group rule", appliesTo: "everything in the group", to: INTERNET_RULES };
}

/** What deleting a rule changes, including where else it stops applying. */
export function deleteConsequence(rule: AppBlockRule): string | null {
  const kind = resolvedScopeKind(rule);
  if (kind === "all") return "Applies to every device, not just this one.";
  if (kind === "group") return "Applies to every device in its group, not just this one.";
  return null;
}

/** A reported capability value as a phrase ("needs_privilege" → "needs privilege"). */
export function capabilityPhrase(status: string | null): string {
  return (status ?? "unsupported").replace(/_/g, " ");
}
