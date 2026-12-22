import { Link } from "react-router-dom";
import { ArrowRight } from "lucide-react";
import { DnsDiagnosticsCard } from "./DnsDiagnosticsCard";
import { DnsStatusPanel } from "@/features/network/dns-status/DnsStatusPanel";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { DnsBlockPageCard } from "./DnsBlockPageCard";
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
        title="Gateway status"
        description="Check that your gateway is running and test a lookup."
      />
      {isAdmin ? (
        <RequireDnsManagement>
          {({ supported }) =>
            supported.diagnostics ? <DnsDiagnosticsCard householdId={household.id} /> : null
          }
        </RequireDnsManagement>
      ) : null}
      <DnsStatusPanel householdId={household.id} canManage={isAdmin} />
    </div>
  );
}

export function DnsServicesPage() {
  return (
    <RequireDnsManagement>
      {({ desired, editor }) => (
        <div className="space-y-8">
          <SettingsPageHeader
            title="Apps and services"
            description="Block an app or service on every device with one switch."
          />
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
          <Link
            to="/network/dns/status"
            className="flex items-center justify-between gap-4 rounded-xl border border-border px-5 py-4 text-sm outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span>
              <span className="block font-medium">Gateway status</span>
              <span className="text-muted-foreground">
                Check that DNS is running and test a lookup
              </span>
            </span>
            <ArrowRight className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
          </Link>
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
