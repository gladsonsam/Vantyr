import { Link } from "react-router-dom";
import { DnsSetupCard } from "./DnsSetupCard";
import { DnsDiagnosticsCard } from "./DnsDiagnosticsCard";
import { DnsStatusPanel } from "@/features/network/dns-status/DnsStatusPanel";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { DnsLocalRecordsCard } from "./DnsLocalRecordsCard";
import { DnsBlockPageCard } from "./DnsBlockPageCard";
import { DnsListsCard } from "./DnsListsCard";
import { DnsPrivacyCard } from "./DnsPrivacyCard";
import { DnsAnswersCard } from "./DnsAnswersCard";
import { DnsAccessCard } from "./DnsAccessCard";
import { DnsUpstreamsCard } from "./DnsUpstreamsCard";
import { DnsRuntimeCard } from "./DnsRuntimeCard";
import { DnsDevicesCard } from "./DnsDevicesCard";
import { DnsDeviceSafeSearchCard } from "./DnsDeviceSafeSearchCard";
import { DnsSafeSearchCard } from "./DnsSafeSearchCard";
import { DnsServicePresets } from "./DnsServicePresets";
import { DnsServicesCard } from "./DnsServicesCard";
import { RequireDnsManagement } from "./dnsManagementContext";

/** What each DNS gateway reports. A report is the worker's own statement, never verified enforcement. */
export function DnsStatusPage() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  return (
    <div className="space-y-8">
      <SettingsPageHeader
        title="DNS overview"
        description="Set up protection, check your gateway, and test a DNS lookup."
      />
      {isAdmin ? (
        <RequireDnsManagement>
          {({ supported, desired }) => (
            <div className="space-y-8">
              <DnsSetupCard desired={desired} />
              {supported.diagnostics ? <DnsDiagnosticsCard householdId={household.id} /> : null}
            </div>
          )}
        </RequireDnsManagement>
      ) : null}
      <DnsStatusPanel householdId={household.id} canManage={isAdmin} />
    </div>
  );
}

export function DnsListsPage() {
  return (
    <RequireDnsManagement>
      {({ householdId, desired, editor }) => (
        <DnsListsCard householdId={householdId} desired={desired} editor={editor} />
      )}
    </RequireDnsManagement>
  );
}

export function DnsServicesPage() {
  return (
    <RequireDnsManagement>
      {({ desired, editor }) => (
        <div className="space-y-8">
          <DnsServicePresets desired={desired} editor={editor} />
          <DnsServicesCard desired={desired} editor={editor} />
        </div>
      )}
    </RequireDnsManagement>
  );
}

export function DnsBlockPage() {
  return (
    <RequireDnsManagement>
      {({ desired, editor }) => <DnsBlockPageCard desired={desired} editor={editor} />}
    </RequireDnsManagement>
  );
}

export function DnsSettingsPage() {
  return (
    <RequireDnsManagement>
      {({ householdId, desired, supported, editor }) => (
        <div className="space-y-8">
          {supported.upstream_settings ? (
            <DnsUpstreamsCard desired={desired} editor={editor} />
          ) : null}
          {supported.access_settings ? <DnsAccessCard desired={desired} editor={editor} /> : null}
          <DnsRuntimeCard
            householdId={householdId}
            desired={desired}
            supported={supported}
            editor={editor}
          />
          {supported.safe_search ? <DnsSafeSearchCard desired={desired} editor={editor} /> : null}
          {supported.answer_settings ? <DnsAnswersCard desired={desired} editor={editor} /> : null}
          {supported.retention_controls ? <DnsPrivacyCard householdId={householdId} /> : null}
          <details className="rounded-xl border border-border p-5">
            <summary className="cursor-pointer text-sm font-medium">Advanced settings</summary>
            <div className="mt-5 space-y-5">
              <DnsBlockPageCard desired={desired} editor={editor} />
              <Link
                className="inline-block text-sm text-primary underline-offset-4 hover:underline"
                to="/network/dns/other"
              >
                Gateway configuration details
              </Link>
            </div>
          </details>
        </div>
      )}
    </RequireDnsManagement>
  );
}

export function DnsLocalRecordsPage() {
  return (
    <RequireDnsManagement>
      {({ desired, editor, supported }) => (
        <div className="space-y-6">
          <SettingsPageHeader
            title="Local records"
            description="Give an exact DNS name an address or an alias on your network."
          />
          {supported.local_records ? (
            <DnsLocalRecordsCard desired={desired} editor={editor} />
          ) : (
            <p>Update the server and gateway to manage local records.</p>
          )}
        </div>
      )}
    </RequireDnsManagement>
  );
}
export function DnsDevicesPage() {
  return (
    <RequireDnsManagement>
      {({ householdId, desired, editor, supported }) => (
        <div className="space-y-6">
          <SettingsPageHeader
            title="Device DNS settings"
            description="Choose which DNS settings a device inherits and which it overrides."
          />
          {supported.device_dns ? (
            <DnsDevicesCard householdId={householdId} desired={desired} editor={editor} />
          ) : supported.device_safe_search ? (
            <DnsDeviceSafeSearchCard householdId={householdId} desired={desired} editor={editor} />
          ) : null}
        </div>
      )}
    </RequireDnsManagement>
  );
}
