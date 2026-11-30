import { Spinner } from "@vantyr/ui/components/spinner";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import {
  AvailabilityGate,
  UnavailableSection,
} from "@/features/network/components/AvailabilityGate";
import type { DnsView } from "@/features/network/runtime/types";
import { useDnsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { AccessCard, CacheCard, FilteringCard, LoggingCard } from "./DnsSettingsCards";
import { EncryptedCard, RewritesCard, UpstreamsCard } from "./DnsReadOnlyCards";
import { RequireDnsManagement } from "./dnsManagementContext";
import { PendingDnsSection } from "./PendingDnsSection";
import { DnsSettingsNotices, DnsSettingsStatusLine } from "./DnsRuntimeStatus";
import { DnsSettingsEditContext, useDnsSettingsEditState } from "./dnsSettingsEdit";

/** Versioned (compare-and-set) runtime settings: one conflict state for every control on the page. */
function ReadyDnsSections({ dns }: { dns: DnsView }) {
  const edit = useDnsSettingsEditState(dns.settingsVersion);
  const demo = dns.source === "demo";
  const supported = dns.supportedSettings;
  return (
    <DnsSettingsEditContext.Provider value={edit}>
      <div className="space-y-3">
        {demo ? (
          <h3 className="text-sm font-medium text-muted-foreground">
            Demo preview — the server doesn’t manage these settings yet
          </h3>
        ) : null}
        <DnsSettingsStatusLine dns={dns} />
        <DnsSettingsNotices />
      </div>
      <AvailabilityGate title="Allow and block rules" value={dns.filtering}>
        {(value) => <FilteringCard filtering={value} />}
      </AvailabilityGate>
      <AvailabilityGate title="Upstream servers" value={dns.upstreams}>
        {(upstreams) => <UpstreamsCard upstreams={upstreams} />}
      </AvailabilityGate>
      <AvailabilityGate title="Local records" value={dns.rewrites}>
        {(rewrites) => <RewritesCard rewrites={rewrites} />}
      </AvailabilityGate>
      <AvailabilityGate title="Encrypted DNS" value={dns.encrypted}>
        {(encrypted) => <EncryptedCard encrypted={encrypted} />}
      </AvailabilityGate>
      <AvailabilityGate title="Other cache details" value={dns.cache}>
        {(value) => <CacheCard cache={value} supported={supported} />}
      </AvailabilityGate>
      <AvailabilityGate title="Access" value={dns.access}>
        {(value) => <AccessCard access={value} supported={supported} />}
      </AvailabilityGate>
      <AvailabilityGate title="Query log" value={dns.logging}>
        {(value) => <LoggingCard logging={value} supported={supported} />}
      </AvailabilityGate>
    </DnsSettingsEditContext.Provider>
  );
}

/** The other DNS controls, from the runtime snapshot. Unavailable stays unavailable; nothing is faked. */
function RuntimeDnsSections() {
  const query = useDnsQuery();
  if (query.isPending) {
    return (
      <div className="flex items-center justify-center gap-2 rounded-xl border border-border/70 bg-card/10 py-12 text-sm text-muted-foreground">
        <Spinner /> Loading…
      </div>
    );
  }
  if (query.isError) {
    return (
      <LoadFailedCard message="Couldn’t load DNS settings." onRetry={() => void query.refetch()} />
    );
  }
  if (query.data.state === "unavailable") {
    return <UnavailableSection title="Other DNS settings" reason={query.data.reason} />;
  }
  return <ReadyDnsSections dns={query.data.data} />;
}

/**
 * Everything DNS the server does not manage yet: the demo-only previews (read-only upstreams, local
 * records, access, query log) and the "Not available yet" list. Nothing here is a working server control.
 */
export function DnsOtherPage() {
  return (
    <RequireDnsManagement>
      {() => (
        <div className="space-y-8">
          <SettingsPageHeader
            title="Other settings"
            description="DNS settings this server does not manage yet. They stay with the gateway operator, and nothing here changes a real gateway."
          />
          <RuntimeDnsSections />
          <PendingDnsSection />
        </div>
      )}
    </RequireDnsManagement>
  );
}
