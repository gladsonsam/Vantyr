import { useQuery } from "@tanstack/react-query";
import { HugeiconsIcon } from "@hugeicons/react";
import { Dices, EyeOff, Megaphone, ShieldAlert } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { api } from "@/api";
import { dnsKeys } from "@/api/queries/dnsManagement";
import type { DnsBlockingList, DnsOperation, DnsSubscriptionSource } from "@/api/types";
import { RetryButton } from "@/components/common/ActionNotice";
import { SectionEmpty } from "@/components/common/SectionCard";
import { ApplyingText, GatewayNotice } from "@/features/network/dns-status/GatewayNotice";
import { useGatewayProgress } from "@/features/network/dns-status/gatewayState";
import { BlockListHead, BlockListRow } from "@/features/network/dns/BlockListRow";
import { DnsCustomRulesCard } from "@/features/network/dns/DnsCustomRulesCard";
import { DnsListsCard } from "@/features/network/dns/DnsListsCard";
import { RequireDnsManagement } from "@/features/network/dns/dnsManagementContext";
import { CUSTOM_DOMAINS_ID } from "@/features/network/dns/dnsQuickRules";
import { SERVICE_PRESETS } from "@/features/network/dns/dnsServicePresets";
import {
  categoryName,
  listInUse,
  listReport,
  useListRefresh,
} from "@/features/network/dns/listStatus";
import { LinkRow } from "@/features/network/dns/SettingRow";
import type { DnsManagement } from "@/features/network/dns/useDnsConfig";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { cn } from "@/lib/utils";
import { BlockedWebsitesCard } from "./BlockedWebsitesCard";
import { CategorySetup } from "./CategorySetup";

const CATEGORY_ICON = {
  mixed: Megaphone,
  adult: EyeOff,
  gambling: Dices,
  security: ShieldAlert,
} as const;

/** The changes that leave exactly `selected` of the suggested lists on. */
function operations(
  lists: DnsBlockingList[],
  selected: ReadonlySet<string>,
  saved: DnsSubscriptionSource[],
): DnsOperation[] {
  const result: DnsOperation[] = [];
  const sources = new Map(saved.map((source) => [source.id, source]));
  for (const list of lists) {
    const existing = sources.get(list.id);
    if (selected.has(list.id) && !existing) result.push({ op: "add_list", source: list.source });
    else if (existing && existing.enabled !== selected.has(list.id))
      result.push({ op: "set_list", id: list.id, patch: { enabled: selected.has(list.id) } });
  }
  return result;
}

export function NetworkBlockingPage() {
  return (
    <RequireDnsManagement>
      {(management) => <Blocking management={management} />}
    </RequireDnsManagement>
  );
}

function Blocking({ management }: { management: DnsManagement }) {
  const { householdId, desired, editor, supported } = management;
  const catalog = useQuery({
    queryKey: [...dnsKeys.root(householdId), "blocking-catalog"],
    queryFn: () => api.dnsBlockingCatalog(householdId),
  });
  const progress = useGatewayProgress(householdId, desired?.config_version ?? 0);
  const suggested = new Set((catalog.data?.lists ?? []).map((list) => list.id));
  return (
    <div className="space-y-6">
      <GatewayNotice progress={progress} />
      <WhatToBlock management={management} catalog={catalog} progress={progress} />
      <BlockedWebsitesCard desired={desired} editor={editor} />
      {/* Until the suggestions are known, their lists would show up here with a second switch. */}
      {catalog.isPending ? null : (
        <DnsListsCard
          householdId={householdId}
          desired={desired}
          editor={editor}
          gateways={progress.status.data?.gateways}
          suggested={suggested}
        />
      )}
      {supported.custom_rules ? <DnsCustomRulesCard desired={desired} editor={editor} /> : null}
      <CategorySetup home={householdId} />
    </div>
  );
}

function WhatToBlock({
  management,
  catalog,
  progress,
}: {
  management: DnsManagement;
  catalog: import("@tanstack/react-query").UseQueryResult<
    import("@/api/types").DnsBlockingCatalog,
    Error
  >;
  progress: ReturnType<typeof useGatewayProgress>;
}) {
  const { householdId, desired, editor } = management;
  const refresh = useListRefresh(householdId);
  const lists = catalog.data?.lists ?? [];
  const sources = new Map((desired?.config.sources ?? []).map((source) => [source.id, source]));
  const active = new Set([...sources.values()].filter((s) => s.enabled).map((s) => s.id));
  const allOn = lists.every((list) => active.has(list.id));
  const apply = (ids: ReadonlySet<string>) =>
    void editor.run(operations(lists, ids, [...sources.values()]), desired?.config_version ?? 0);
  const toggle = (id: string, on: boolean) => {
    const next = new Set(active);
    if (on) next.add(id);
    else next.delete(id);
    apply(next);
  };
  return (
    <SettingsSection
      title="What to block"
      help="Ads that come from the same address as the page itself, like on YouTube, can’t be blocked this way."
      action={
        <>
          <ApplyingText progress={progress} />
          {catalog.isError ? <RetryButton onClick={() => void catalog.refetch()} /> : null}
          {allOn ? null : (
            <Button
              variant="outline"
              size="sm"
              disabled={editor.busy || editor.conflict}
              onClick={() => apply(new Set([...active, ...lists.map((list) => list.id)]))}
            >
              Turn on all
            </Button>
          )}
        </>
      }
    >
      {lists.length ? (
        <BlockListHead label="Category" />
      ) : (
        <SectionEmpty>{catalog.isError ? "Couldn’t load the categories" : "Loading…"}</SectionEmpty>
      )}
      {lists.map((list) => {
        const report = listReport(progress.status.data?.gateways, list.id);
        const enabled = active.has(list.id);
        const Icon = CATEGORY_ICON[list.category];
        return (
          <BlockListRow
            key={list.id}
            title={categoryName(list)}
            icon={
              <Icon
                aria-hidden="true"
                className={cn(
                  "size-5 shrink-0",
                  enabled && listInUse(report) ? "text-primary" : "text-muted-foreground",
                )}
              />
            }
            source={sources.get(list.id)}
            enabled={enabled}
            report={report}
            about={{
              publisher: list.source.metadata.publisher,
              homepage: list.homepage,
              license: list.license_url,
            }}
            desired={desired}
            editor={editor}
            refresh={refresh}
            onToggle={(on) => toggle(list.id, on)}
          />
        );
      })}
      <LinkRow to="/network/dns/services" label="Apps and services">
        <BlockedApps selected={desired?.config.selected_services ?? []} />
      </LinkRow>
    </SettingsSection>
  );
}

/** The icons of the blocked apps, so the row says what is behind it. */
function BlockedApps({ selected }: { selected: string[] }) {
  const ids = selected.filter((id) => id !== CUSTOM_DOMAINS_ID);
  const icons = SERVICE_PRESETS.filter((item) => ids.includes(item.definition.id)).slice(0, 6);
  return (
    <span className="flex items-center gap-2.5 text-muted-foreground">
      {icons.map((item) => (
        <HugeiconsIcon
          key={item.definition.id}
          icon={item.icon}
          className="size-4.5 text-primary max-sm:hidden"
          aria-hidden="true"
        />
      ))}
      <span className="tabular-nums">{ids.length ? `${ids.length} blocked` : "None blocked"}</span>
    </span>
  );
}
