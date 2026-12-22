import { SlidersHorizontal } from "lucide-react";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { PageLoading } from "@/features/network/components/PageLoading";
import type { Availability, DnsView } from "@/features/network/runtime/types";
import { useDnsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { EncryptedCard, FilteringCard, UpstreamsCard } from "./DnsReadOnlyCards";
import { AccessCard, CacheCard, LoggingCard } from "./DnsSettingsCards";
import { RequireDnsManagement } from "./dnsManagementContext";
import {
  DNS_SETTINGS_CONFLICT,
  DnsSettingsEditContext,
  useDnsSettingsEditState,
} from "./dnsSettingsEdit";
import { BackLink } from "./SettingRow";

const ready = <T,>(value: Availability<T>) => (value.state === "ready" ? value.data : null);

/** Versioned (compare-and-set) runtime settings: one conflict state for every control on the page. */
function OtherSettings({ dns }: { dns: DnsView }) {
  const edit = useDnsSettingsEditState(dns.settingsVersion);
  const supported = dns.supportedSettings;
  const upstreams = ready(dns.upstreams);
  const access = ready(dns.access);
  const filtering = ready(dns.filtering);
  const encrypted = ready(dns.encrypted);
  const cache = ready(dns.cache);
  const logging = ready(dns.logging);
  return (
    <DnsSettingsEditContext.Provider value={edit}>
      {edit.conflict ? (
        <ActionNotice
          tone="warning"
          title={DNS_SETTINGS_CONFLICT}
          action={
            <RetryButton label="Reload" pending={edit.reloading} onClick={() => edit.reload()} />
          }
        />
      ) : null}
      {edit.error ? <ActionNotice title={edit.error} /> : null}
      {upstreams ? <UpstreamsCard upstreams={upstreams} /> : null}
      {access ? <AccessCard access={access} supported={supported} /> : null}
      {filtering ? <FilteringCard filtering={filtering} /> : null}
      {encrypted ? <EncryptedCard encrypted={encrypted} /> : null}
      {cache ? <CacheCard cache={cache} supported={supported} /> : null}
      {logging ? <LoggingCard logging={logging} supported={supported} /> : null}
    </DnsSettingsEditContext.Provider>
  );
}

function RuntimeSettings() {
  const query = useDnsQuery();
  if (query.isPending) return <PageLoading />;
  if (query.isError)
    return (
      <LoadFailedCard message="Couldn’t load DNS settings" onRetry={() => void query.refetch()} />
    );
  if (query.data.state === "unavailable")
    return (
      <EmptyState
        title="This server has no other DNS settings"
        icon={<SlidersHorizontal className="size-5" />}
        iconVariant="icon"
      />
    );
  return <OtherSettings dns={query.data.data} />;
}

/** What the gateway's own configuration says, for the parts Vantyr does not manage. */
export function DnsOtherPage() {
  return (
    <RequireDnsManagement>
      {() => (
        <div className="space-y-6">
          <BackLink to="/network/dns/settings">Settings</BackLink>
          <RuntimeSettings />
        </div>
      )}
    </RequireDnsManagement>
  );
}
