import { useHref } from "react-router-dom";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { DnsStatusPanel } from "@/features/network/dns-status/DnsStatusPanel";
import { GATEWAY_STATE, useGatewayProgress } from "@/features/network/dns-status/gatewayState";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { useDnsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { cn } from "@/lib/utils";
import { DnsAccessCard } from "./DnsAccessCard";
import { DnsAnswersCard } from "./DnsAnswersCard";
import { DnsBlockPageCard } from "./DnsBlockPageCard";
import { DnsDeviceSafeSearchCard } from "./DnsDeviceSafeSearchCard";
import { DnsDevicesCard } from "./DnsDevicesCard";
import { DnsDiagnosticsCard } from "./DnsDiagnosticsCard";
import { DnsPrivacyCard } from "./DnsPrivacyCard";
import { DnsRuntimeCard } from "./DnsRuntimeCard";
import { DnsSafeSearchCard } from "./DnsSafeSearchCard";
import { DnsServicePresets } from "./DnsServicePresets";
import { DnsServicesCard } from "./DnsServicesCard";
import { DnsUpstreamsCard } from "./DnsUpstreamsCard";
import { RequireDnsManagement } from "./dnsManagementContext";
import { BackLink, LinkRow } from "./SettingRow";
import type { DnsManagement } from "./useDnsConfig";

/** What each DNS gateway last said about itself, and a lookup to try. */
export function DnsStatusPage() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const href = useHref(`/network/dns-status/${household.id}`);
  return (
    <div className="space-y-6">
      <div className="flex items-center justify-between gap-4">
        <BackLink to="/network/dns/settings">Settings</BackLink>
        {isAdmin ? (
          <CopyTextButton
            text={new URL(href, window.location.origin).href}
            label="Copy share link"
          />
        ) : null}
      </div>
      <DnsStatusPanel householdId={household.id} canManage={isAdmin} />
      {isAdmin ? (
        <RequireDnsManagement>
          {({ supported }) =>
            supported.diagnostics ? <DnsDiagnosticsCard householdId={household.id} /> : null
          }
        </RequireDnsManagement>
      ) : null}
    </div>
  );
}

export function DnsServicesPage() {
  return (
    <RequireDnsManagement>
      {({ desired, editor }) => (
        <div className="space-y-6">
          <BackLink to="/network/dns/blocking">Blocking</BackLink>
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
      {({ desired, editor }) => (
        <div className="space-y-6">
          <BackLink to="/network/dns/settings">Settings</BackLink>
          <DnsBlockPageCard desired={desired} editor={editor} />
        </div>
      )}
    </RequireDnsManagement>
  );
}

export function DnsSettingsPage() {
  return (
    <RequireDnsManagement>{(management) => <DnsSettings {...management} />}</RequireDnsManagement>
  );
}

function DnsSettings({ householdId, desired, supported, editor }: DnsManagement) {
  return (
    <div className="space-y-6">
      <SettingsSection>
        <GatewayRow householdId={householdId} version={desired?.config_version ?? 0} />
      </SettingsSection>
      {supported.upstream_settings ? <DnsUpstreamsCard desired={desired} editor={editor} /> : null}
      {supported.safe_search ? <DnsSafeSearchCard desired={desired} editor={editor} /> : null}
      <DnsRuntimeCard
        householdId={householdId}
        desired={desired}
        supported={supported}
        editor={editor}
      />
      {supported.access_settings ? <DnsAccessCard desired={desired} editor={editor} /> : null}
      {supported.answer_settings ? <DnsAnswersCard desired={desired} editor={editor} /> : null}
      {supported.retention_controls ? <DnsPrivacyCard householdId={householdId} /> : null}
      <SettingsSection>
        <LinkRow to="/network/dns/block-page" label="Block page" />
        <GatewayDetailsRow />
      </SettingsSection>
    </div>
  );
}

function GatewayRow({ householdId, version }: { householdId: string; version: number }) {
  const { state } = useGatewayProgress(householdId, version);
  const shown = state && state !== "none" ? GATEWAY_STATE[state] : null;
  return (
    <LinkRow to="/network/dns/status" label="Gateway status">
      <span className={cn("text-sm", shown?.text ?? "text-muted-foreground")}>
        {state === "none" ? "Not connected" : shown?.label}
      </span>
    </LinkRow>
  );
}

/** Only for servers that report the gateway's other settings. */
function GatewayDetailsRow() {
  const query = useDnsQuery();
  return query.data?.state === "ready" ? (
    <LinkRow to="/network/dns/other" label="Other gateway settings" />
  ) : null;
}

export function DnsDevicesPage() {
  return (
    <RequireDnsManagement>
      {({ householdId, desired, editor, supported }) => {
        const Card = supported.device_dns ? DnsDevicesCard : DnsDeviceSafeSearchCard;
        return supported.device_dns || supported.device_safe_search ? (
          <Card householdId={householdId} desired={desired} editor={editor} />
        ) : null;
      }}
    </RequireDnsManagement>
  );
}
