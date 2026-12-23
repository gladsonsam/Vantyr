import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { notify } from "@/app/providers/notifications";
import { useOptionalDnsManagement } from "@/features/network/dns/useDnsConfig";
import { quickRuleFor, quickRuleOperations } from "@/features/network/dns/dnsQuickRules";
import type { NetworkEvent } from "@/features/network/runtime/types";

const LABEL = { block: "Block", allow: "Allow", unblock: "Unblock", disallow: "Undo" } as const;

/** Block or allow the site right where you noticed it. It covers the name and its
 * subdomains, on every device. */
export function QuickRuleButton({
  event,
  sayForAll = false,
}: {
  event: NetworkEvent;
  /** On one device's page the label must say that the change is not only for that device. */
  sayForAll?: boolean;
}) {
  const management = useOptionalDnsManagement();
  const [saving, setSaving] = useState(false);
  if (!management) return null;
  const { desired, editor, supported } = management;
  const rule = quickRuleFor(event, desired, Boolean(supported.custom_rules));
  if (!rule) return null;
  const done = rule.state === "done" ? rule.label : null;
  const offer = rule.state === "done" ? rule.undo : rule;
  if (!offer) return <span className="text-sm text-muted-foreground">{done}</span>;
  const verb = done ? "Undo" : LABEL[offer.kind];
  const label = sayForAll && !done ? `${verb} for all` : verb;
  const apply = async () => {
    setSaving(true);
    try {
      await editor.submit(quickRuleOperations(offer, desired), {
        basisVersion: desired?.config_version ?? 0,
        basisConfig: desired?.config ?? null,
      });
    } catch (e) {
      notify.error(
        `Couldn’t ${verb.toLowerCase()} ${offer.domain}`,
        e instanceof Error ? e.message : "Try again.",
      );
    } finally {
      setSaving(false);
    }
  };
  return (
    <>
      {done ? <span className="text-sm text-muted-foreground max-sm:mr-3">{done}</span> : null}
      <Button
        variant="ghost"
        size="sm"
        className="text-muted-foreground group-hover:text-foreground max-sm:border max-sm:border-border sm:last:-mr-2.5"
        aria-label={
          done ? `Undo, ${offer.domain} is ${done.toLowerCase()}` : `${label} ${offer.domain}`
        }
        title={done ? undefined : `${verb} ${offer.domain} and its subdomains on every device`}
        disabled={editor.busy || editor.conflict}
        onClick={() => void apply()}
      >
        {saving ? <Spinner /> : null}
        {label}
      </Button>
    </>
  );
}
