import { api } from "@/api";
import { Button } from "@vantyr/ui/components/button";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { ServiceIcon } from "@/features/devices/components/ServiceIcon";
import { Globe, X } from "lucide-react";
import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { analyticsKeys, analyticsQueries, type AnalyticsRange } from "@/api/queries/analytics";
import { cn, fmtDateTime } from "@/lib/utils";
import { isAdminRole } from "@/features/auth/permissions";
import { AssignCategoryDialog } from "@/features/agent-detail/components/AssignCategoryDialog";
import {
  categorySlices,
  formatShare,
  mergeSites,
  msToHuman,
  stripWww,
  summarizeAnalytics,
  totalVisits,
  type CategorySlice,
} from "@/features/agent-detail/lib/analytics";
import { categoryOf } from "@/features/agent-detail/lib/monitoring";
import type { AssignTarget } from "@/features/agent-detail/lib/assignCategoryForm";
import { appColor } from "@/features/activity/appColor";
import type { DashboardRole } from "@/api/types";

type RangeKey = AnalyticsRange;
const RANGES: { value: RangeKey; label: string }[] = [
  { value: "1h", label: "1 hour" },
  { value: "24h", label: "24 hours" },
  { value: "7d", label: "7 days" },
  { value: "30d", label: "30 days" },
];

const NO_ROWS: never[] = [];
/** Legend entries shown before "Show all"; the bar always includes every category. */
const LEGEND_PREVIEW = 5;
const OTHER_COLOR = "var(--muted-foreground)";

type SiteRows = Awaited<ReturnType<typeof api.agentAnalyticsUrlSites>>["rows"];
type AssignHandler = (
  kind: "domain" | "url",
  value: string,
  hostname: string,
  url?: string | null,
) => void;

export function AnalyticsTab({
  agentId,
  dashboardRole = null,
}: {
  agentId: string;
  dashboardRole?: DashboardRole | null;
}) {
  const canAdmin = isAdminRole(dashboardRole);
  const [range, setRange] = useState<RangeKey>("7d");
  const [selectedCategoryKey, setSelectedCategoryKey] = useState<string | null>(null);
  const [assignTarget, setAssignTarget] = useState<AssignTarget | null>(null);
  const data = useBrowsingAnalytics(agentId, range, selectedCategoryKey);

  const openAssign: AssignHandler = (kind, value, hostname, url) =>
    setAssignTarget({ kind, value, hostname, url: url ?? null });

  return (
    <div className="flex flex-col gap-6">
      {data.failed ? (
        <ActionNotice
          title="Couldn’t load all browsing data"
          action={<RetryButton onClick={data.refresh} />}
        />
      ) : null}
      <SectionCard
        title="Browsing"
        action={
          <SegmentToggle label="Time range" value={range} onChange={setRange} options={RANGES} />
        }
        bodyClassName="space-y-5"
      >
        {data.nothingYet ? (
          <SectionEmpty>No browsing</SectionEmpty>
        ) : (
          <>
            <dl className="flex flex-wrap gap-x-12 gap-y-4">
              <Metric label="Total time" value={msToHuman(data.totalMs)} />
              <Metric label="Visits" value={data.visits.toLocaleString()} />
            </dl>
            <CategoryShare
              slices={data.slices}
              otherMs={data.otherMs}
              totalMs={data.totalMs}
              selectedKey={selectedCategoryKey}
              onSelect={(key) =>
                setSelectedCategoryKey((current) => (current === key ? null : key))
              }
            />
          </>
        )}
      </SectionCard>

      <AssignCategoryDialog
        target={assignTarget}
        agentId={agentId}
        canAdmin={canAdmin}
        onClose={() => setAssignTarget(null)}
      />

      {data.nothingYet ? null : (
        <TopSites
          sites={data.sites}
          loading={data.loading || data.sitesLoading}
          activeCategoryLabel={data.activeCategoryLabel}
          onClearCategory={() => setSelectedCategoryKey(null)}
          canAdmin={canAdmin}
          onAssign={openAssign}
        />
      )}
    </div>
  );
}

/** Loads the three analytics feeds for the range and derives everything the tab shows from them. */
function useBrowsingAnalytics(
  agentId: string,
  range: RangeKey,
  selectedCategoryKey: string | null,
) {
  const queryClient = useQueryClient();
  // While the range or category filter changes, keep showing this agent's previous rows (never
  // another agent's) until the new window arrives.
  const keepAgentRows = <T,>(
    previous: T | undefined,
    previousQuery?: { queryKey: readonly unknown[] },
  ) => (previousQuery?.queryKey[1] === agentId ? previous : undefined);
  const categoriesQuery = useQuery({
    ...analyticsQueries.categories(agentId, range),
    placeholderData: keepAgentRows,
  });
  const sitesQuery = useQuery({
    ...analyticsQueries.sites(agentId, range, selectedCategoryKey),
    placeholderData: keepAgentRows,
  });
  // Sessions are fetched only so the total is accurate when the category rows lag or are capped.
  const sessionsQuery = useQuery({
    ...analyticsQueries.sessions(agentId, range),
    placeholderData: keepAgentRows,
  });
  const categories = categoriesQuery.data?.rows ?? NO_ROWS;
  const sites = useMemo(() => mergeSites(sitesQuery.data?.rows ?? NO_ROWS), [sitesQuery.data]);
  const sessions = sessionsQuery.data?.rows ?? NO_ROWS;
  const loading = categoriesQuery.isFetching || sessionsQuery.isFetching;
  const sitesLoading = sitesQuery.isFetching;

  const { totalMs } = useMemo(
    () => summarizeAnalytics(categories, sites, sessions),
    [categories, sites, sessions],
  );
  const visits = useMemo(() => totalVisits(categories, sites), [categories, sites]);
  const { slices, otherMs } = useMemo(
    () => categorySlices(categories, totalMs),
    [categories, totalMs],
  );
  const activeCategoryLabel = selectedCategoryKey
    ? (categories.find((c) => c.category_key === selectedCategoryKey)?.category_label ??
      selectedCategoryKey)
    : null;

  return {
    sites,
    slices,
    otherMs,
    totalMs,
    visits,
    loading,
    sitesLoading,
    activeCategoryLabel,
    failed: categoriesQuery.isError || sitesQuery.isError || sessionsQuery.isError,
    nothingYet:
      !loading && !sitesLoading && totalMs === 0 && categories.length === 0 && !selectedCategoryKey,
    refresh: () => void queryClient.invalidateQueries({ queryKey: analyticsKeys.agent(agentId) }),
  };
}

function Metric({ label, value }: { label: string; value: string }) {
  return (
    <div>
      <dt className="text-sm text-muted-foreground">{label}</dt>
      <dd className="text-2xl font-semibold tracking-tight tabular-nums">{value}</dd>
    </div>
  );
}

/** Where the time went: one stacked bar, and a legend whose entries filter the site list below. */
function CategoryShare({
  slices,
  otherMs,
  totalMs,
  selectedKey,
  onSelect,
}: {
  slices: CategorySlice[];
  otherMs: number;
  totalMs: number;
  selectedKey: string | null;
  onSelect: (key: string) => void;
}) {
  const [showAll, setShowAll] = useState(false);
  if (slices.length === 0) return null;
  const legend = showAll ? slices : slices.slice(0, LEGEND_PREVIEW);
  const showOther = otherMs > 0 && otherMs / Math.max(totalMs, 1) >= 0.02;
  return (
    <div className="flex flex-col gap-3">
      <div aria-hidden className="flex h-3 gap-0.5 overflow-hidden rounded-full bg-muted">
        {slices.map((slice) => (
          <div
            key={slice.key || slice.label}
            style={{
              flexGrow: slice.share,
              flexBasis: 0,
              minWidth: 3,
              background: colorFor(slice.key || slice.label),
            }}
            className={cn(
              "transition-opacity",
              selectedKey && selectedKey !== slice.key && "opacity-25",
            )}
          />
        ))}
        {showOther && (
          <div
            style={{
              flexGrow: otherMs / Math.max(totalMs, 1),
              flexBasis: 0,
              background: OTHER_COLOR,
            }}
            className="opacity-25"
          />
        )}
      </div>
      <div className="-mx-2 flex flex-wrap gap-1">
        {legend.map((slice) => {
          const active = selectedKey != null && selectedKey === slice.key;
          return (
            <button
              key={slice.key || slice.label}
              type="button"
              disabled={!slice.key}
              aria-pressed={slice.key ? active : undefined}
              title={msToHuman(slice.timeMs)}
              onClick={() => onSelect(slice.key)}
              className={cn(
                "inline-flex h-9 cursor-pointer items-center gap-2 rounded-lg px-2 text-sm transition-colors hover:bg-muted/60 focus-visible:outline-2 focus-visible:outline-ring disabled:cursor-default disabled:hover:bg-transparent",
                active && "bg-muted",
                selectedKey && !active && "opacity-60",
              )}
            >
              <span
                className="h-4 w-1 shrink-0 rounded-full"
                style={{ background: colorFor(slice.key || slice.label) }}
                aria-hidden
              />
              {slice.label}
              <span className="text-muted-foreground tabular-nums">{formatShare(slice.share)}</span>
            </button>
          );
        })}
        {showOther && (
          <span className="inline-flex h-9 items-center gap-2 px-2 text-sm text-muted-foreground">
            <span
              className="h-4 w-1 shrink-0 rounded-full opacity-40"
              style={{ background: OTHER_COLOR }}
              aria-hidden
            />
            Other
            <span className="tabular-nums">{formatShare(otherMs / Math.max(totalMs, 1))}</span>
          </span>
        )}
        {slices.length > LEGEND_PREVIEW && (
          <Button
            variant="ghost"
            size="sm"
            className="self-center"
            aria-expanded={showAll}
            onClick={() => setShowAll((v) => !v)}
          >
            {showAll ? "Show fewer" : `${slices.length - LEGEND_PREVIEW} more`}
          </Button>
        )}
      </div>
    </div>
  );
}

function colorFor(key: string): string {
  return key ? appColor(key) : OTHER_COLOR;
}

function TopSites({
  sites,
  loading,
  activeCategoryLabel,
  onClearCategory,
  canAdmin,
  onAssign,
}: {
  sites: SiteRows;
  loading: boolean;
  activeCategoryLabel: string | null;
  onClearCategory: () => void;
  canAdmin: boolean;
  onAssign: AssignHandler;
}) {
  const maxMs = sites.reduce((max, r) => Math.max(max, Number(r.time_ms) || 0), 0);
  return (
    <SectionCard
      rows
      title="Sites"
      action={
        activeCategoryLabel ? (
          <Button
            variant="secondary"
            size="sm"
            onClick={onClearCategory}
            aria-label={`Stop showing only ${activeCategoryLabel}`}
          >
            {activeCategoryLabel}
            <X />
          </Button>
        ) : null
      }
    >
      {sites.length === 0 ? (
        <SectionEmpty>{loading ? "Loading…" : "No sites"}</SectionEmpty>
      ) : (
        sites.map((r) => (
          <SiteRow key={r.hostname} row={r} maxMs={maxMs} canAdmin={canAdmin} onAssign={onAssign} />
        ))
      )}
    </SectionCard>
  );
}

function SiteRow({
  row,
  maxMs,
  canAdmin,
  onAssign,
}: {
  row: SiteRows[number];
  maxMs: number;
  canAdmin: boolean;
  onAssign: AssignHandler;
}) {
  const host = (row.hostname || "").trim();
  const name = stripWww(host) || "Unknown site";
  const timeMs = Number(row.time_ms) || 0;
  const category = categoryOf(row.category_label || row.category_key);
  const visits = Number(row.visit_count) || 0;
  return (
    <div
      className="flex items-center gap-4 px-5 py-3 text-sm"
      title={`${visits.toLocaleString()} visits, last ${fmtDateTime(row.last_ts)}`}
    >
      <ServiceIcon name={host} domain fallback={Globe} className="size-4 shrink-0" />
      <span className="min-w-0 flex-1 truncate font-medium">{name}</span>
      <span className="w-40 min-w-0 truncate text-muted-foreground max-md:hidden">
        {host && canAdmin ? (
          <button
            type="button"
            title="Change the category"
            onClick={() => onAssign("domain", host, host, null)}
            className="max-w-full cursor-pointer truncate rounded-sm outline-none hover:text-foreground hover:underline focus-visible:ring-2 focus-visible:ring-ring"
          >
            {category ?? "Add category"}
          </button>
        ) : (
          category
        )}
      </span>
      <span
        aria-hidden="true"
        className="h-1.5 w-32 shrink-0 overflow-hidden rounded-full bg-muted max-sm:hidden"
      >
        <span
          className="block h-full rounded-full"
          style={{
            width: `${maxMs > 0 ? Math.max((timeMs / maxMs) * 100, 2) : 0}%`,
            background: colorFor(row.category_key || ""),
          }}
        />
      </span>
      <span className="w-16 shrink-0 text-right tabular-nums">{msToHuman(timeMs)}</span>
    </div>
  );
}
