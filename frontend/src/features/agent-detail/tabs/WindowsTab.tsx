import { Activity, History } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { DataTableColumnHeader } from "@/components/common/data-table/DataTableColumnHeader";
import { createDataTableColumns } from "@/components/common/data-table/features";
import { useDataTable } from "@/components/common/data-table/useDataTable";
import { useCallback, useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { agentQueries } from "@/api/queries/agents";
import { prettyAppLabel } from "@/lib/appNames";
import { AppIcon } from "@/components/common/AppIcon";
import { applyActivityStateToSearchParams } from "@/features/activity/activityUrl";
import { useAgentToolsPath } from "@/features/agent-detail/agentToolsPath";
import { agentRecallHref } from "@/features/recall/lib/recallUrl";
import type { AgentInfo, WindowEvent as WindowEventRow } from "@/api/types";
import { capabilityAvailable } from "@/features/agent-detail/lib/agentCapabilities";
import { CapabilityNotice } from "@/features/agent-detail/components/CapabilityNotice";
import {
  MonitoringCard,
  ROW_ACTIONS_CLASS,
  ROW_ACTION_BUTTON_CLASS,
} from "@/features/agent-detail/components/MonitoringCard";
import { titleRestatesApp } from "@/features/agent-detail/lib/monitoring";
import { DayTimeCell } from "@/components/common/data-table/DayTimeCell";

interface WindowEvent {
  id: number;
  window_title: string;
  exe_name: string;
  app_display?: string;
  timestamp: string;
  user?: string | null;
}

interface WindowsTabProps {
  agentId: string;
  agentInfo?: AgentInfo | null;
}

function matchesWindow(item: WindowEvent, filteringText: string): boolean {
  const searchText = filteringText.toLowerCase();
  return (
    (item.app_display || "").toLowerCase().includes(searchText) ||
    (item.exe_name || "").toLowerCase().includes(searchText) ||
    (item.window_title || "").toLowerCase().includes(searchText) ||
    (item.user || "").toLowerCase().includes(searchText)
  );
}

const columnHelper = createDataTableColumns<WindowEvent>();

function windowColumns(
  agentId: string,
  openInActivity: (q: string) => void,
  openInRecall: (iso: string) => void,
) {
  return columnHelper.columns([
    columnHelper.accessor((item) => item.user ?? undefined, {
      id: "user",
      header: ({ column }) => <DataTableColumnHeader column={column} title="User" />,
      cell: ({ row }) => row.original.user || "—",
      meta: { className: "whitespace-nowrap", hideWhenUniform: true },
    }),
    columnHelper.accessor("timestamp", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Time" />,
      cell: ({ row, table }) => (
        <DayTimeCell table={table} columnId="timestamp" ts={row.original.timestamp} />
      ),
      meta: { className: "whitespace-nowrap text-[13px] text-muted-foreground tabular-nums" },
    }),
    columnHelper.accessor("exe_name", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Application" />,
      cell: ({ row, table }) => {
        const item = row.original;
        return (
          <div className="flex items-center gap-2">
            <AppIcon agentId={agentId} exeName={item.exe_name} size={16} />
            <button
              type="button"
              onClick={() => table.setGlobalFilter(item.exe_name ?? "")}
              title={`Only show ${item.exe_name}`}
              className="inline-flex min-h-7 cursor-pointer items-center p-0 text-left hover:underline max-sm:min-h-7 pointer-coarse:min-h-9"
            >
              {prettyAppLabel({ exeName: item.exe_name, appDisplay: item.app_display })}
            </button>
          </div>
        );
      },
      meta: { className: "whitespace-nowrap" },
    }),
    columnHelper.accessor("window_title", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Window" />,
      cell: ({ row }) => {
        const item = row.original;
        const title = titleRestatesApp(item.window_title, item.app_display, item.exe_name)
          ? ""
          : item.window_title;
        return (
          <div className="flex items-center justify-between gap-2.5">
            <span className="min-w-0 truncate text-muted-foreground" title={title || undefined}>
              {title}
            </span>
            <span className={ROW_ACTIONS_CLASS}>
              {item.window_title?.trim() ? (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className={ROW_ACTION_BUTTON_CLASS}
                  aria-label="Show in timeline"
                  title="Show in timeline"
                  onClick={() => openInActivity(item.window_title)}
                >
                  <Activity />
                </Button>
              ) : null}
              {item.timestamp ? (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className={ROW_ACTION_BUTTON_CLASS}
                  aria-label="Open in Recall"
                  title="Open in Recall"
                  onClick={() => openInRecall(item.timestamp)}
                >
                  <History />
                </Button>
              ) : null}
            </span>
          </div>
        );
      },
      meta: { className: "w-full max-w-0 max-sm:basis-full" },
    }),
  ]);
}

const WINDOWS_PAGE = { limit: 500 };
const NO_WINDOWS: WindowEvent[] = [];

function toWindowEvents({ rows }: { rows: WindowEventRow[] }): WindowEvent[] {
  return rows.map((row, i) => ({
    // `hwnd` is a window handle, not an event id: the same window focused
    // repeatedly yields the same hwnd, so using it as the row key collides
    // (React duplicate-key warning, and rows can be dropped on re-render).
    // The endpoint returns no per-row id, so key on position.
    id: i + 1,
    window_title: row.title ?? "—",
    exe_name: row.app ?? "—",
    app_display: row.app_display?.trim() ? row.app_display : (row.app ?? "—"),
    timestamp: row.ts,
    user: row.user ?? null,
  }));
}

export function WindowsTab({ agentId, agentInfo }: WindowsTabProps) {
  const navigate = useNavigate();
  const activeWindowAvailable = capabilityAvailable(agentInfo, "active_window");
  const windowsQuery = useQuery({
    ...agentQueries.windows(agentId, WINDOWS_PAGE),
    enabled: activeWindowAvailable,
    select: toWindowEvents,
  });
  const items = windowsQuery.data ?? NO_WINDOWS;

  const toolsPath = useAgentToolsPath();
  const openInActivity = useCallback(
    (q: string) => {
      const qs = applyActivityStateToSearchParams(new URLSearchParams(), { q });
      navigate(`${toolsPath}?${qs.toString()}`);
    },
    [toolsPath, navigate],
  );

  // "What was actually on screen then?" — the question this table could never answer.
  const openInRecall = useCallback(
    (iso: string) => navigate(agentRecallHref(iso, toolsPath)),
    [toolsPath, navigate],
  );

  const columns = useMemo(
    () => windowColumns(agentId, openInActivity, openInRecall),
    [agentId, openInActivity, openInRecall],
  );
  const table = useDataTable({
    data: items,
    columns,
    initialSorting: [{ id: "timestamp", desc: true }],
    filterFn: matchesWindow,
  });

  if (!activeWindowAvailable) {
    return (
      <CapabilityNotice
        info={agentInfo}
        capability="active_window"
        title="Window tracking unavailable"
      />
    );
  }

  return (
    <MonitoringCard
      title="Apps"
      table={table}
      query={windowsQuery}
      dayGroupColumn="timestamp"
      empty="No apps recorded yet"
    />
  );
}
