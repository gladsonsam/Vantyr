import type { AppBlockRule } from "@/api/types";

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

/** Who set a block that this page can't undo (null: set for this device alone, so it can be changed here). */
export function blockSourceLabel(source: string | null): string | null {
  if (source === "all") return "an all-devices rule";
  if (source === "group") return "a group rule";
  return null;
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
