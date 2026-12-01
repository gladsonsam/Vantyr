import { Link } from "react-router-dom";
import { ArrowRight, SlidersHorizontal } from "lucide-react";
import type { DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
export function DnsSetupCard({ desired }: { desired: DnsDesiredView | null }) {
  const runtime = desired?.config.runtime;
  const sources = desired?.config.sources.filter((source) => source.enabled).length ?? 0;
  const rows = [
    {
      to: "/network/dns/filters",
      label: "Choose what to block",
      description: sources
        ? `${sources} filter ${sources === 1 ? "list" : "lists"} selected`
        : "Ads, trackers, adult content, and your own rules",
    },
    {
      to: "/network/dns/settings",
      label: "Choose DNS servers",
      description: runtime?.upstream_settings
        ? "Custom DNS servers saved"
        : "Keep gateway defaults or choose encrypted DNS",
    },
    {
      to: "/network/dns/devices",
      label: "Set up devices",
      description: "Device addresses, custom servers, filtering, and activity",
    },
    {
      to: "/network/dns/records",
      label: "Add local names",
      description: "Give a printer, NAS, or home server an easy name",
    },
    {
      to: "/network/router",
      label: "Connect your network",
      description: "Keep router DHCP on and give devices the Vantyr DNS address",
    },
  ];
  return (
    <SettingsSection
      title="DNS setup"
      icon={<SlidersHorizontal />}
      help="Save your preferences here, then check the gateway status below to see when they have been applied."
    >
      <div className="divide-y divide-border/60">
        <p className="px-5 py-4 text-sm text-muted-foreground">
          Your router assigns network addresses using DHCP. Keep that enabled and set its DNS server
          to Vantyr. Devices may need to reconnect or renew their lease to pick up the change.
        </p>
        {rows.map((row) => (
          <Link
            key={row.to}
            to={row.to}
            className="flex items-center justify-between gap-4 px-5 py-4 hover:bg-muted/30 focus-visible:outline focus-visible:outline-ring"
          >
            <div>
              <p className="text-sm font-medium">{row.label}</p>
              <p className="mt-1 text-xs text-muted-foreground">{row.description}</p>
            </div>
            <ArrowRight className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
          </Link>
        ))}
      </div>
    </SettingsSection>
  );
}
