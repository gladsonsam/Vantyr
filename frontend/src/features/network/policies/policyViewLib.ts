import { errorText, isApiError } from "@/api";
import type { DroppedPolicyContent } from "@/api/queries/network";
import type { NetworkPolicyException, NetworkPolicyRule } from "@/api/types/network";
import type { HouseholdNames } from "@/features/network/components/useHouseholdNames";

export const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

/** Clear text for a failed read of a stored revision or diff. */
export function readError(error: unknown, what = "revision"): string {
  if (isApiError(error)) {
    if (error.status === 404) return `This ${what} is no longer available.`;
    if (error.status === 403) return "You don’t have permission to see these policies.";
  }
  return errorText(error);
}

export function droppedText(item: DroppedPolicyContent): string {
  switch (item.kind) {
    case "person_rules":
      return plural(item.count, "person rule");
    case "exceptions":
      return plural(item.count, "temporary approval");
    case "category_matchers":
      return plural(item.count, "category rule");
    case "any_matchers":
      return plural(item.count, "match-everything rule");
    case "baseline_allow":
      return plural(item.count, "allow rule for everyone");
  }
}

export function scopeLabel(scope: string, names: HouseholdNames): string {
  if (scope === "baseline") return "Everyone";
  if (scope.startsWith("profile:")) return scope.slice("profile:".length);
  if (scope.startsWith("person:")) return names.person(scope.slice("person:".length));
  return scope;
}

export function formatSeconds(secs: number): string {
  if (secs % 86400 === 0) return plural(secs / 86400, "day");
  if (secs % 3600 === 0) return plural(secs / 3600, "hour");
  if (secs % 60 === 0) return plural(secs / 60, "minute");
  return plural(secs, "second");
}

export function matcherText(matcher: NetworkPolicyRule["matcher"]): string {
  if (matcher === "any") return "Everything";
  if ("domain_suffix" in matcher) return `${matcher.domain_suffix} and subdomains`;
  if ("host_exact" in matcher) return `${matcher.host_exact} only`;
  if ("category" in matcher) return `Category ${matcher.category}`;
  if ("http_path_exact" in matcher) {
    return `${matcher.http_path_exact.host}${matcher.http_path_exact.path} only`;
  }
  if ("http_path_prefix" in matcher) {
    return `${matcher.http_path_prefix.host}${matcher.http_path_prefix.path} and below`;
  }
  return "Unknown";
}

const TRAFFIC: Record<string, string> = { http: "Web requests", dns: "DNS lookups" };

/** What a temporary approval covers, by name. */
export function approvalScopeText(
  scope: NetworkPolicyException["scope"],
  names: HouseholdNames,
): string {
  if ("device" in scope) return names.device(scope.device);
  if ("person" in scope) return names.person(scope.person);
  const { action, device_id } = scope.device_action;
  return `${TRAFFIC[action] ?? action} on ${names.device(device_id)}`;
}

/** "Allow youtube.com and subdomains and 2 more", for one line in a table. */
export function rulesSummary(rules: NetworkPolicyRule[]): string {
  const [first] = rules;
  if (!first) return "No rules";
  const text = `${first.effect === "allow" ? "Allow" : "Block"} ${matcherText(first.matcher)}`;
  return rules.length === 1 ? text : `${text} and ${rules.length - 1} more`;
}
