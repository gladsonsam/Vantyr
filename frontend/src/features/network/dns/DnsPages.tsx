import { DnsStatusPanel } from "@/features/network/dns-status/DnsStatusPanel";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { DnsBlockPageCard } from "./DnsBlockPageCard";
import { DnsListsCard } from "./DnsListsCard";
import { DnsRuntimeCard } from "./DnsRuntimeCard";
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
        title="Status"
        description="What each DNS gateway has fetched, applied and reported. Delivery is not application, and a report is not verification."
      />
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
          <DnsRuntimeCard
            householdId={householdId}
            desired={desired}
            supported={supported}
            editor={editor}
          />
          {supported.safe_search ? <DnsSafeSearchCard desired={desired} editor={editor} /> : null}
          {supported.device_safe_search ? (
            <DnsDeviceSafeSearchCard householdId={householdId} desired={desired} editor={editor} />
          ) : null}
        </div>
      )}
    </RequireDnsManagement>
  );
}
