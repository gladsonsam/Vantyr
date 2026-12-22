import type { DnsDesiredView, DnsServiceDomain, DnsOperation } from "@/api/types";
import type { NetworkEvent } from "@/features/network/runtime/types";
import { eventDecision } from "@/features/network/activity/evidenceLib";

/** The service that holds the domains typed on the Blocking page or blocked from the query log. */
export const CUSTOM_DOMAINS_ID = "custom-domains";

export function customBlockedDomains(desired: DnsDesiredView | null): DnsServiceDomain[] {
  return (
    desired?.config.catalog?.services.find((service) => service.id === CUSTOM_DOMAINS_ID)
      ?.domains ?? []
  );
}

/** Replaces the household's own blocked domains and leaves every other service as it is. */
export function setCustomBlockedDomains(
  desired: DnsDesiredView | null,
  domains: DnsServiceDomain[],
): DnsOperation[] {
  const version = (desired?.config_version ?? 0) + 1;
  const others =
    desired?.config.catalog?.services.filter((service) => service.id !== CUSTOM_DOMAINS_ID) ?? [];
  const selected = desired?.config.selected_services.filter((id) => id !== CUSTOM_DOMAINS_ID) ?? [];
  return [
    {
      op: "set_catalog",
      catalog: {
        version: `local-${version}`,
        services: domains.length
          ? [
              ...others,
              {
                id: CUSTOM_DOMAINS_ID,
                label: "Websites you block",
                version: String(version),
                domains,
              },
            ]
          : others,
      },
    },
    { op: "select_services", ids: domains.length ? [...selected, CUSTOM_DOMAINS_ID] : selected },
  ];
}

const exception = (domain: string) => `@@||${domain}^`;
const covers = (rule: string, domain: string) => domain === rule || domain.endsWith(`.${rule}`);
const ruleLines = (desired: DnsDesiredView | null) =>
  (desired?.config.runtime.custom_rules ?? "").split("\n");

function customRuleOperation(lines: string[]): DnsOperation {
  const rules = lines.join("\n").trim();
  return rules ? { op: "set_custom_rules", rules } : { op: "reset_custom_rules" };
}

export interface QuickRuleOffer {
  state: "offer";
  kind: "block" | "allow" | "unblock" | "disallow";
  domain: string;
}

export type QuickRule =
  /** One click changes it. `domain` is the name the change is about, which may be a parent domain. */
  | QuickRuleOffer
  /** Already changed; this query was answered before that. `undo` takes the change back. */
  | { state: "done"; label: "Now blocked" | "Now allowed"; undo: QuickRuleOffer | null };

/**
 * What one click can do about a query. Null when it is not a plain list or website decision: an access
 * rule, a safety rule or a blocked app has its own page, and a button here would not change it.
 */
export function quickRuleFor(
  event: NetworkEvent,
  desired: DnsDesiredView | null,
  customRules: boolean,
): QuickRule | null {
  const domain = event.subject.trim().toLowerCase().replace(/\.$/, "");
  if (!/^[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(domain)) return null;
  const blocked = customBlockedDomains(desired).filter((item) =>
    item.type === "suffix" ? covers(item.value, domain) : item.value === domain,
  );
  const decision = eventDecision(event);
  if (decision === "allow")
    return blocked[0]
      ? {
          state: "done",
          label: "Now blocked",
          undo: { state: "offer", kind: "unblock", domain: blocked[0].value },
        }
      : { state: "offer", kind: "block", domain };
  if (decision !== "deny" || !event.dns?.filterBlocked) return null;
  if (event.dns.filterSourceKind === "service") {
    if (event.dns.filterSourceId !== CUSTOM_DOMAINS_ID) return null;
    return blocked[0]
      ? { state: "offer", kind: "unblock", domain: blocked[0].value }
      : { state: "done", label: "Now allowed", undo: null };
  }
  if (event.dns.filterSourceKind !== "list" || !customRules) return null;
  return ruleLines(desired).some((line) => line.trim() === exception(domain))
    ? {
        state: "done",
        label: "Now allowed",
        undo: { state: "offer", kind: "disallow", domain },
      }
    : { state: "offer", kind: "allow", domain };
}

export function quickRuleOperations(
  rule: QuickRuleOffer,
  desired: DnsDesiredView | null,
): DnsOperation[] {
  const blocked = customBlockedDomains(desired);
  if (rule.kind === "unblock")
    return setCustomBlockedDomains(
      desired,
      blocked.filter((item) => item.value !== rule.domain),
    );
  const lines = ruleLines(desired);
  if (rule.kind === "allow") return [customRuleOperation([...lines, exception(rule.domain)])];
  const kept = lines.filter((line) => line.trim() !== exception(rule.domain));
  if (rule.kind === "disallow") return [customRuleOperation(kept)];
  // Blocking also withdraws an earlier "allow" for the same name, so the two never disagree.
  return [
    ...setCustomBlockedDomains(desired, [...blocked, { type: "suffix", value: rule.domain }]),
    ...(kept.length !== lines.length ? [customRuleOperation(kept)] : []),
  ];
}
