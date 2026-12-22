import { Globe, History, Image as ImageIcon } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { DataTableColumnHeader } from "@/components/common/data-table/DataTableColumnHeader";
import { createDataTableColumns } from "@/components/common/data-table/features";
import { useDataTable } from "@/components/common/data-table/useDataTable";
import { useMemo, useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { ruleQueries } from "@/api/queries/rules";
import type { AlertRuleEvent, AppBlockEvent, AlertRuleRow, AppBlockRule } from "@/api/types";
import { AppIcon } from "@/components/common/AppIcon";
import { alertChannelLabel } from "./alertChannels";
import { prettyAppLabel } from "@/lib/appNames";
import { ScreenshotDialog } from "@/components/common/ScreenshotDialog";
import { DayTimeCell } from "@/components/common/data-table/DayTimeCell";
import {
  MonitoringCard,
  ROW_ACTION_BUTTON_CLASS,
} from "@/features/agent-detail/components/MonitoringCard";

// ── Shared bits ───────────────────────────────────────────────────────────────

const SCOPE: Record<string, string> = { all: "All devices", group: "Group" };

// ── Alert events table ────────────────────────────────────────────────────────

interface AlertEventRow {
  id: number;
  rule_id: number | null;
  rule_name: string;
  channel: string;
  snippet: string;
  has_screenshot: boolean;
  created_at: string;
}

const ALERT_EVENTS_PAGE = { limit: 500, offset: 0 };
const NO_ALERT_EVENTS: AlertEventRow[] = [];

function toAlertEventRows(data: { rows: AlertRuleEvent[] }): AlertEventRow[] {
  return (data.rows ?? []).map((r) => ({
    id: Number(r.id ?? 0),
    rule_id: r.rule_id != null ? Number(r.rule_id) : null,
    rule_name: String(r.rule_name ?? ""),
    channel: String(r.channel ?? ""),
    snippet: String(r.snippet ?? ""),
    has_screenshot: Boolean(r.has_screenshot),
    created_at: String(r.created_at ?? ""),
  }));
}

function matchesAlertEvent(item: AlertEventRow, text: string): boolean {
  const q = text.toLowerCase();
  return (
    item.rule_name.toLowerCase().includes(q) ||
    item.snippet.toLowerCase().includes(q) ||
    item.channel.toLowerCase().includes(q) ||
    alertChannelLabel(item.channel).toLowerCase().includes(q)
  );
}

const alertColumnHelper = createDataTableColumns<AlertEventRow>();

function alertEventColumns(onPreview: (id: number) => void, onViewTimeline?: (ts: string) => void) {
  return alertColumnHelper.columns([
    alertColumnHelper.accessor("created_at", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Time" />,
      cell: ({ row, table }) => (
        <DayTimeCell table={table} columnId="created_at" ts={row.original.created_at} />
      ),
      meta: { className: "whitespace-nowrap text-[13px] text-muted-foreground tabular-nums" },
    }),
    alertColumnHelper.accessor("rule_name", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Rule" />,
      cell: ({ row }) => <span className="font-medium">{row.original.rule_name || "—"}</span>,
      meta: { className: "whitespace-nowrap max-sm:basis-full max-sm:order-first" },
    }),
    alertColumnHelper.display({
      id: "snippet",
      header: "What happened",
      cell: ({ row }) => (
        <span className="block truncate text-muted-foreground" title={row.original.snippet}>
          {row.original.snippet || alertChannelLabel(row.original.channel)}
        </span>
      ),
      meta: { className: "w-full max-w-0 max-sm:basis-full" },
    }),
    alertColumnHelper.display({
      id: "actions",
      header: () => <span className="sr-only">Evidence</span>,
      cell: ({ row }) => {
        const r = row.original;
        return (
          <div className="flex items-center justify-end gap-0.5">
            {r.has_screenshot ? (
              <Button
                variant="ghost"
                size="sm"
                className="gap-1.5 pointer-coarse:h-9"
                aria-label={`View screenshot for ${r.rule_name || "alert"}`}
                onClick={() => onPreview(r.id)}
              >
                <ImageIcon /> Screenshot
              </Button>
            ) : null}
            {onViewTimeline ? (
              <Button
                variant="ghost"
                size="icon-sm"
                className={ROW_ACTION_BUTTON_CLASS}
                aria-label="Show in timeline"
                title="Show in timeline"
                onClick={() => onViewTimeline(r.created_at)}
              >
                <History />
              </Button>
            ) : null}
          </div>
        );
      },
      meta: { className: "whitespace-nowrap" },
    }),
  ]);
}

function AlertEventsTable({
  query,
  onViewTimeline,
  toggle,
}: {
  query: ReturnType<typeof useAlertEvents>;
  onViewTimeline?: (ts: string) => void;
  toggle: ReactNode;
}) {
  const items = query.data ?? NO_ALERT_EVENTS;
  const [previewId, setPreviewId] = useState<number | null>(null);

  const columns = useMemo(() => alertEventColumns(setPreviewId, onViewTimeline), [onViewTimeline]);
  const table = useDataTable({
    data: items,
    columns,
    pageSize: 25,
    initialSorting: [{ id: "created_at", desc: true }],
    filterFn: matchesAlertEvent,
  });

  return (
    <MonitoringCard
      title="Alerts"
      table={table}
      query={query}
      dayGroupColumn="created_at"
      empty="No alerts"
      actions={toggle}
    >
      <ScreenshotDialog eventId={previewId} onClose={() => setPreviewId(null)} />
    </MonitoringCard>
  );
}

function useAlertEvents(agentId: string) {
  return useQuery({
    ...ruleQueries.agentAlertEvents(agentId, ALERT_EVENTS_PAGE),
    select: toAlertEventRows,
  });
}

// ── App block events table ────────────────────────────────────────────────────

const killColumnHelper = createDataTableColumns<AppBlockEvent>();

const KILLS_PAGE = { limit: 500 };
const NO_KILLS: AppBlockEvent[] = [];

const toKills = (data: { rows: AppBlockEvent[] }) => data.rows;

function useAppBlockEvents(agentId: string) {
  return useQuery({ ...ruleQueries.agentAppBlockEvents(agentId, KILLS_PAGE), select: toKills });
}

function matchesKill(item: AppBlockEvent, text: string): boolean {
  const q = text.toLowerCase();
  return (
    item.exe_name.toLowerCase().includes(q) || (item.rule_name ?? "").toLowerCase().includes(q)
  );
}

function appBlockColumns(agentId: string) {
  return killColumnHelper.columns([
    killColumnHelper.accessor("killed_at", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Time" />,
      cell: ({ row, table }) => (
        <DayTimeCell table={table} columnId="killed_at" ts={row.original.killed_at} />
      ),
      meta: { className: "whitespace-nowrap text-[13px] text-muted-foreground tabular-nums" },
    }),
    killColumnHelper.accessor("exe_name", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="App" />,
      cell: ({ row }) => (
        <div className="flex items-center gap-2" title={row.original.exe_name}>
          <AppIcon agentId={agentId} exeName={row.original.exe_name} size={16} />
          <span>{prettyAppLabel({ exeName: row.original.exe_name })}</span>
        </div>
      ),
      meta: { className: "whitespace-nowrap max-sm:order-first" },
    }),
    killColumnHelper.accessor((item) => item.rule_name ?? undefined, {
      id: "rule",
      header: ({ column }) => <DataTableColumnHeader column={column} title="Blocked by" />,
      cell: ({ row }) =>
        row.original.rule_name ?? <span className="text-muted-foreground">Rule removed</span>,
      meta: { className: "w-full" },
    }),
  ]);
}

function AppBlockEventsTable({
  agentId,
  query,
  toggle,
}: {
  agentId: string;
  query: ReturnType<typeof useAppBlockEvents>;
  toggle: ReactNode;
}) {
  const items = query.data ?? NO_KILLS;

  const columns = useMemo(() => appBlockColumns(agentId), [agentId]);
  const table = useDataTable({
    data: items,
    columns,
    pageSize: 25,
    initialSorting: [{ id: "killed_at", desc: true }],
    filterFn: matchesKill,
  });

  return (
    <MonitoringCard
      title="Blocked apps"
      table={table}
      query={query}
      dayGroupColumn="killed_at"
      empty="No blocked apps"
      actions={toggle}
    />
  );
}

// ── Rules ──────────────────────────────────────────────────────

interface EffectiveRules {
  alertRules: AlertRuleRow[];
  appRules: AppBlockRule[];
  netBlocked: boolean;
  netSource: string | null;
}

const NO_EFFECTIVE_RULES: EffectiveRules = {
  alertRules: [],
  appRules: [],
  netBlocked: false,
  netSource: null,
};

function toEffectiveRules(r: {
  alert_rules: AlertRuleRow[];
  app_block_rules: AppBlockRule[];
  internet_blocked: boolean;
  internet_block_source: "all" | "group" | "agent" | null;
}): EffectiveRules {
  return {
    alertRules: r.alert_rules,
    appRules: r.app_block_rules,
    netBlocked: r.internet_blocked,
    netSource: r.internet_block_source,
  };
}

function RuleRow({
  icon,
  name,
  detail,
  scope,
}: {
  icon?: ReactNode;
  name: string;
  detail?: string;
  scope?: string | null;
}) {
  return (
    <div className="flex items-center gap-4 px-5 py-3 text-sm">
      <span className="flex min-w-0 flex-1 items-center gap-2.5">
        {icon}
        <span className="shrink-0 font-medium">{name}</span>
        <span className="truncate text-muted-foreground" title={detail}>
          {detail}
        </span>
      </span>
      <span className="shrink-0 text-muted-foreground">{(scope && SCOPE[scope]) ?? ""}</span>
    </div>
  );
}

/** Everything that applies to this device right now, wherever it was set. */
function ActiveRules({ agentId }: { agentId: string }) {
  const rulesQuery = useQuery({ ...ruleQueries.effectiveRules(agentId), select: toEffectiveRules });
  if (rulesQuery.isError)
    return (
      <ActionNotice
        title="Couldn’t load the rules"
        action={<RetryButton onClick={() => void rulesQuery.refetch()} />}
      />
    );
  const rules = rulesQuery.data ?? NO_EFFECTIVE_RULES;
  const none = !rules.netBlocked && rules.alertRules.length + rules.appRules.length === 0;
  return (
    <SectionCard rows title="Rules">
      {rules.netBlocked ? (
        <RuleRow
          icon={<Globe className="size-4 text-destructive" aria-hidden="true" />}
          name="Internet blocked"
          scope={rules.netSource}
        />
      ) : null}
      {rules.appRules.map((r) => (
        <RuleRow
          key={`app-${r.id}`}
          icon={<AppIcon agentId={agentId} exeName={r.exe_pattern} size={16} />}
          name={`${prettyAppLabel({ exeName: r.exe_pattern })} blocked`}
          scope={r.scope_kind}
        />
      ))}
      {rules.alertRules.map((r) => (
        <RuleRow key={`alert-${r.id}`} name={r.name} detail={r.pattern} scope={r.scope_kind} />
      ))}
      {none ? <SectionEmpty>{rulesQuery.isPending ? "Loading…" : "No rules"}</SectionEmpty> : null}
    </SectionCard>
  );
}

// ── Main EventsTab ────────────────────────────────────────────────────────────

type EventKind = "alerts" | "blocked";

export function EventsTab({
  agentId,
  onViewTimeline,
}: {
  agentId: string;
  onViewTimeline?: (timestamp: string) => void;
}) {
  const [kind, setKind] = useState<EventKind>("alerts");
  const alertsQuery = useAlertEvents(agentId);
  const killsQuery = useAppBlockEvents(agentId);
  const toggle = (
    <SegmentToggle<EventKind>
      label="Show"
      value={kind}
      onChange={setKind}
      options={[
        { value: "alerts", label: "Alerts" },
        { value: "blocked", label: "Blocked apps" },
      ]}
    />
  );
  return (
    <div className="flex flex-col gap-6">
      {kind === "alerts" ? (
        <AlertEventsTable query={alertsQuery} onViewTimeline={onViewTimeline} toggle={toggle} />
      ) : (
        <AppBlockEventsTable agentId={agentId} query={killsQuery} toggle={toggle} />
      )}
      <ActiveRules agentId={agentId} />
    </div>
  );
}
