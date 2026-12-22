import { useState, type FormEvent } from "react";
import { X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import type { DnsDesiredView, DnsServiceDomain } from "@/api/types";
import { SectionCard } from "@/components/common/SectionCard";
import type { DnsEditor } from "@/features/network/dns/dnsEditor";
import {
  customBlockedDomains,
  setCustomBlockedDomains,
} from "@/features/network/dns/dnsQuickRules";

/** Single websites, typed here or blocked from the query log. */
export function BlockedWebsitesCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const [domain, setDomain] = useState("");
  const domains = customBlockedDomains(desired);
  const locked = editor.busy || editor.conflict;
  const save = (next: DnsServiceDomain[]) =>
    editor.run(setCustomBlockedDomains(desired, next), desired?.config_version ?? 0);
  const add = async (event: FormEvent) => {
    event.preventDefault();
    const value = domain.trim().toLowerCase().replace(/\.$/, "");
    if (!value || domains.some((item) => item.value === value)) return;
    if (await save([...domains, { type: "suffix", value }])) setDomain("");
  };
  return (
    <SectionCard rows title="Blocked websites" count={domains.length || undefined}>
      <form onSubmit={(event) => void add(event)} className="flex gap-2 px-5 py-3">
        <Input
          aria-label="Website to block"
          placeholder="example.com and its subdomains"
          className="max-w-md"
          value={domain}
          maxLength={253}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          onChange={(event) => setDomain(event.target.value)}
        />
        <Button
          type="submit"
          variant="outline"
          disabled={!domain.trim() || locked || domains.length >= 512}
        >
          Block
        </Button>
      </form>
      {domains.length ? (
        <ul className="max-h-96 divide-y divide-border/50 overflow-y-auto">
          {domains.map((item, index) => (
            <li
              key={item.value}
              className="flex items-center justify-between gap-3 py-1.5 pr-3 pl-5 text-sm hover:bg-muted/30"
            >
              <span className="min-w-0 truncate" title={item.value}>
                {item.value}
              </span>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={`Unblock ${item.value}`}
                title="Unblock"
                disabled={locked}
                onClick={() => void save(domains.filter((_, i) => i !== index))}
              >
                <X />
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
    </SectionCard>
  );
}
