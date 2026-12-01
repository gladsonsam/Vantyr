import { useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { Check, Dices, ExternalLink, EyeOff, ShieldCheck, Trash2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Switch } from "@/components/common/SettingsSwitch";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { dnsKeys } from "@/api/queries/dnsManagement";
import type {
  DnsDesiredView,
  DnsOperation,
  DnsSubscriptionSource,
  DnsBlockingList,
} from "@/api/types";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { DnsCustomRulesCard } from "@/features/network/dns/DnsCustomRulesCard";
import { DnsListsCard } from "@/features/network/dns/DnsListsCard";
import { RequireDnsManagement } from "@/features/network/dns/dnsManagementContext";
import type { DnsEditor } from "@/features/network/dns/dnsEditor";
import { CategorySetup } from "./CategorySetup";

function operations(
  lists: DnsBlockingList[],
  selected: Set<string>,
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

function BlockingControls({
  householdId,
  desired,
  editor,
  customRules,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
  customRules: boolean;
}) {
  const catalog = useQuery({
    queryKey: [...dnsKeys.root(householdId), "blocking-catalog"],
    queryFn: () => api.dnsBlockingCatalog(householdId),
  });
  const status = useQuery({
    queryKey: dnsKeys.status(householdId),
    queryFn: () => api.dnsStatus(householdId),
    refetchInterval: 5000,
  });
  const [domain, setDomain] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const lists = catalog.data?.lists ?? [];
  const saved = desired?.config.sources ?? [];
  const enabled = saved.filter((source) => source.enabled);
  const activeIds = new Set(enabled.map((source) => source.id));
  const familyIds = lists.map((list) => list.id);
  const familyEnabled = familyIds.length > 0 && familyIds.every((id) => activeIds.has(id));
  const gateways = status.data?.gateways ?? [];
  const version = desired?.config_version ?? 0;
  const applied = gateways.filter(
    (gateway) =>
      gateway.status?.applied?.config_version === version &&
      !gateway.status.applied.last_error &&
      status.dataUpdatedAt - Date.parse(gateway.status.received_at) < 120000,
  );
  const reportedSources = gateways.flatMap((gateway) => gateway.status?.sources ?? []);
  const problem = reportedSources.find(
    (source) =>
      enabled.some((saved) => saved.id === source.id) &&
      ["unavailable", "failed_with_last_good", "quarantined"].includes(source.download),
  );
  const applyError = gateways.some((server) => server.status?.applied?.last_error);
  const ready =
    enabled.length > 0 &&
    applied.length > 0 &&
    enabled.every((source) =>
      applied.some((gateway) =>
        gateway.status?.sources.some(
          (report) =>
            report.id === source.id &&
            ["fresh", "stale", "failed_with_last_good"].includes(report.download) &&
            (report.rule_count ?? 0) > 0,
        ),
      ),
    );

  const apply = async (ids: Set<string>) => {
    const ops = operations(lists, ids, saved);
    if (ops.length === 0) {
      setMessage("These lists are already enabled.");
      return;
    }
    setMessage(null);
    if (await editor.run(ops, version)) {
      setMessage("Updating protection…");
      void status.refetch();
    }
  };
  const customService = desired?.config.catalog?.services.find(
    (service) => service.id === "custom-domains",
  );
  const customDomains = customService?.domains ?? [];
  const saveDomains = async (domains: typeof customDomains) => {
    const otherServices =
      desired?.config.catalog?.services.filter((service) => service.id !== "custom-domains") ?? [];
    const selectedServices =
      desired?.config.selected_services.filter((id) => id !== "custom-domains") ?? [];
    const services = domains.length
      ? [
          ...otherServices,
          {
            id: "custom-domains",
            label: "Websites you block",
            version: String(version + 1),
            domains,
          },
        ]
      : otherServices;
    const ok = await editor.run(
      [
        { op: "set_catalog", catalog: { version: `local-${version + 1}`, services } },
        {
          op: "select_services",
          ids: domains.length ? [...selectedServices, "custom-domains"] : selectedServices,
        },
      ],
      version,
    );
    if (ok) setDomain("");
  };
  const addDomain = (event: FormEvent) => {
    event.preventDefault();
    const value = domain.trim().toLowerCase().replace(/\.$/, "");
    if (!value || customDomains.some((item) => item.value === value)) return;
    void saveDomains([...customDomains, { type: "suffix", value }]);
  };
  return (
    <div className="space-y-6">
      <SettingsPageHeader title="Blocking" />
      <RecommendedBlocking
        editor={editor}
        catalog={catalog}
        familyEnabled={familyEnabled}
        apply={apply}
        activeIds={activeIds}
        familyIds={familyIds}
        ready={ready}
      />
      <BlockingStatus
        status={status}
        ready={ready}
        problem={problem}
        applyError={applyError}
        enabled={enabled}
        message={message}
      />
      <BlocklistSelection
        enabled={enabled}
        catalog={catalog}
        lists={lists}
        applied={applied}
        activeIds={activeIds}
        problem={problem}
        editor={editor}
        apply={apply}
      />

      <CategorySetup home={householdId} />
      <section aria-labelledby="custom-blocked-domains" className="space-y-3">
        <h3 id="custom-blocked-domains" className="text-sm font-semibold">
          Websites you block
        </h3>
        <form onSubmit={addDomain} className="flex max-w-xl gap-2">
          <Input
            aria-label="Domain to block"
            placeholder="example.com"
            value={domain}
            maxLength={253}
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => setDomain(event.target.value)}
          />
          <Button
            type="submit"
            variant="outline"
            disabled={
              !domain.trim() || editor.busy || editor.conflict || customDomains.length >= 512
            }
          >
            Block domain
          </Button>
        </form>
        <p className="text-xs text-muted-foreground">Includes subdomains.</p>
        {customDomains.length ? (
          <ul className="divide-y divide-border rounded-xl border border-border">
            {customDomains.map((item, index) => (
              <li
                key={item.value}
                className="flex items-center justify-between gap-3 px-4 py-2.5 text-sm"
              >
                <span className="min-w-0 truncate">{item.value}</span>
                <Button
                  variant="ghost"
                  size="sm"
                  aria-label={`Remove ${item.value}`}
                  disabled={editor.busy || editor.conflict}
                  onClick={() => void saveDomains(customDomains.filter((_, i) => i !== index))}
                >
                  <Trash2 className="size-4" />
                </Button>
              </li>
            ))}
          </ul>
        ) : null}
      </section>
      <p className="text-sm">
        <Link
          to="/network/activity?source=dns&decision=deny"
          className="text-primary underline-offset-4 hover:underline"
        >
          View blocked activity
        </Link>
      </p>
      {customRules ? <DnsCustomRulesCard desired={desired} editor={editor} /> : null}
      <details className="rounded-xl border border-border px-4 py-3">
        <summary className="cursor-pointer text-sm font-medium">Lists & updates</summary>
        <div className="pt-5">
          <DnsListsCard householdId={householdId} desired={desired} editor={editor} />
        </div>
      </details>
      <details className="text-xs text-muted-foreground">
        <summary className="cursor-pointer">Blocking limits</summary>
        <p className="mt-2">
          Domain blocking cannot remove ads served from the same address as a video or page.
        </p>
      </details>
    </div>
  );
}

export function NetworkBlockingPage() {
  return (
    <RequireDnsManagement>
      {(props) => <BlockingControls {...props} customRules={!!props.supported.custom_rules} />}
    </RequireDnsManagement>
  );
}

function RecommendedBlocking({
  editor,
  catalog,
  familyEnabled,
  apply,
  activeIds,
  familyIds,
  ready,
}: {
  editor: DnsEditor;
  catalog: import("@tanstack/react-query").UseQueryResult<
    import("@/api/types").DnsBlockingCatalog,
    Error
  >;
  familyEnabled: boolean;
  apply: (ids: Set<string>) => Promise<void>;
  activeIds: Set<string>;
  familyIds: string[];
  ready: boolean;
}) {
  return (
    <section
      aria-labelledby="recommended-blocking"
      className="flex flex-wrap items-center justify-between gap-5 rounded-xl border border-border bg-muted/20 p-5"
    >
      <div className="max-w-xl">
        <h3
          id="recommended-blocking"
          className="mb-1 flex items-center gap-2 text-sm font-semibold"
        >
          <ShieldCheck className="size-4 text-primary" />
          Family protection
        </h3>
        <p className="text-sm text-muted-foreground">Ads & tracking / Adult content / Gambling</p>
      </div>
      <Button
        disabled={editor.busy || editor.conflict || !catalog.data || familyEnabled}
        onClick={() => void apply(new Set([...activeIds, ...familyIds]))}
      >
        {editor.busy ? <Spinner /> : familyEnabled ? <Check className="size-4" /> : null}
        {familyEnabled
          ? ready
            ? "Family protection on"
            : "Finishing setup…"
          : "Turn on family protection"}
      </Button>
    </section>
  );
}

function BlocklistSelection({
  enabled,
  catalog,
  lists,
  applied,
  activeIds,
  problem,
  editor,
  apply,
}: {
  enabled: DnsSubscriptionSource[];
  catalog: import("@tanstack/react-query").UseQueryResult<
    import("@/api/types").DnsBlockingCatalog,
    Error
  >;
  lists: DnsBlockingList[];
  applied: import("@/api/types").DnsGatewayStatus[];
  activeIds: Set<string>;
  problem: import("@/api/types").DnsSourceStatus | undefined;
  editor: DnsEditor;
  apply: (ids: Set<string>) => Promise<void>;
}) {
  return (
    <section aria-labelledby="blocklist-selection" className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h3 id="blocklist-selection" className="text-sm font-semibold">
          What to block
        </h3>
        <span className="text-xs text-muted-foreground">{enabled.length} enabled</span>
      </div>
      {catalog.isPending ? (
        <div className="flex gap-2 py-6 text-sm text-muted-foreground">
          <Spinner />
          Loading suggested lists…
        </div>
      ) : catalog.isError ? (
        <div role="alert" className="text-sm text-destructive">
          Couldn’t load suggested lists.{" "}
          <button type="button" onClick={() => void catalog.refetch()} className="underline">
            Retry
          </button>
        </div>
      ) : (
        <div className="divide-y divide-border rounded-xl border border-border">
          {lists.map((list) => {
            const sourceReport = applied
              .flatMap((server) => server.status?.sources ?? [])
              .find((source) => source.id === list.id);
            const Icon =
              list.category === "adult"
                ? EyeOff
                : list.category === "gambling"
                  ? Dices
                  : ShieldCheck;
            const usable =
              sourceReport &&
              ["fresh", "stale", "failed_with_last_good"].includes(sourceReport.download) &&
              (sourceReport.rule_count ?? 0) > 0;
            return (
              <div key={list.id} className="flex items-start gap-3 px-4 py-4">
                <Icon className="mt-0.5 size-5 shrink-0 text-muted-foreground" aria-hidden="true" />
                <div className="min-w-0 flex-1">
                  <label
                    htmlFor={`blocking-${list.id}`}
                    className="cursor-pointer text-sm font-medium"
                  >
                    {list.category === "mixed" ? "Ads & tracking" : list.title}
                  </label>
                  <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
                    {activeIds.has(list.id) ? (
                      <span>
                        {usable
                          ? "Active"
                          : problem?.id === list.id
                            ? "Needs attention"
                            : "Turning on…"}
                      </span>
                    ) : null}
                    <details>
                      <summary className="cursor-pointer underline-offset-4 hover:underline">
                        About this list
                      </summary>
                      <div className="mt-2 flex flex-wrap items-center gap-4">
                        <span>
                          {list.source.metadata.publisher} / {list.source.metadata.title}
                        </span>
                        <a
                          href={list.homepage}
                          target="_blank"
                          rel="noreferrer"
                          className="inline-flex items-center gap-1 underline-offset-4 hover:underline"
                        >
                          Source
                          <ExternalLink className="size-3" />
                        </a>
                        <a
                          href={list.license_url}
                          target="_blank"
                          rel="noreferrer"
                          className="underline-offset-4 hover:underline"
                        >
                          Licence
                        </a>
                      </div>
                    </details>
                  </div>
                </div>
                <Switch
                  id={`blocking-${list.id}`}
                  className="mt-1"
                  checked={activeIds.has(list.id)}
                  disabled={editor.busy || editor.conflict}
                  onCheckedChange={(checked) => {
                    const next = new Set(activeIds);
                    if (checked) next.add(list.id);
                    else next.delete(list.id);
                    void apply(next);
                  }}
                />
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}

function BlockingStatus({
  status,
  ready,
  problem,
  applyError,
  enabled,
  message,
}: {
  status: import("@tanstack/react-query").UseQueryResult<
    import("@/api/types").DnsStatusView,
    Error
  >;
  ready: boolean;
  problem: import("@/api/types").DnsSourceStatus | undefined;
  applyError: boolean;
  enabled: DnsSubscriptionSource[];
  message: string | null;
}) {
  return (
    <div role="status" className="text-sm">
      {status.isError ? (
        <span className="text-muted-foreground">
          Couldn’t check protection status.{" "}
          <button type="button" className="underline" onClick={() => void status.refetch()}>
            Retry
          </button>
        </span>
      ) : ready ? (
        <span className="text-success">
          <Check className="mr-1 inline size-4" /> Blocking active
        </span>
      ) : problem || applyError ? (
        <span className="text-warning">A list needs attention. See update details.</span>
      ) : enabled.length > 0 ? (
        <span className="text-muted-foreground">{message ?? "Updating protection…"}</span>
      ) : (
        <span className="text-muted-foreground">Choose what to block below.</span>
      )}
    </div>
  );
}
