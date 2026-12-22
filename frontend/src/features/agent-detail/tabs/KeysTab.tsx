import { Button } from "@vantyr/ui/components/button";
import { DataTableColumnHeader } from "@/components/common/data-table/DataTableColumnHeader";
import { createDataTableColumns } from "@/components/common/data-table/features";
import { useDataTable } from "@/components/common/data-table/useDataTable";
import { useId, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { agentQueries } from "@/api/queries/agents";
import { cn } from "@/lib/utils";
import { prettyAppLabel } from "@/lib/appNames";
import { AppIcon } from "@/components/common/AppIcon";
import type { AgentInfo, KeySession } from "@/api/types";
import { capabilityAvailable } from "@/features/agent-detail/lib/agentCapabilities";
import { CapabilityNotice } from "@/features/agent-detail/components/CapabilityNotice";
import { MonitoringCard } from "@/features/agent-detail/components/MonitoringCard";
import { isLongText, titleRestatesApp } from "@/features/agent-detail/lib/monitoring";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { DayTimeCell } from "@/components/common/data-table/DayTimeCell";

interface KeystrokeEvent {
  id: number;
  exe_name: string;
  app_display?: string;
  window_title: string;
  keys: string;
  timestamp: string;
  user?: string | null;
}

interface KeysTabProps {
  agentId: string;
  agentInfo?: AgentInfo | null;
}

function applyBackspaceCorrection(text: string): string {
  const stack: string[] = [];
  let i = 0;

  while (i < text.length) {
    if (text.startsWith("[⌫]", i)) {
      if (stack.length > 0) stack.pop();
      i += 3;
    } else if (text.startsWith("[Del]", i)) {
      i += 5;
    } else {
      stack.push(text[i]);
      i++;
    }
  }

  return stack.join("");
}

function matchesKeystroke(item: KeystrokeEvent, filteringText: string): boolean {
  const searchText = filteringText.toLowerCase();
  return (
    (item.app_display || "").toLowerCase().includes(searchText) ||
    (item.exe_name || "").toLowerCase().includes(searchText) ||
    (item.window_title || "").toLowerCase().includes(searchText) ||
    (item.keys || "").toLowerCase().includes(searchText) ||
    (item.user || "").toLowerCase().includes(searchText)
  );
}

/** Typed text, folded after a few lines so one long session doesn't push every other row off screen. */
function TypedText({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  if (!text) return <span className="text-muted-foreground">No text kept</span>;
  const long = isLongText(text);
  return (
    <div className="flex flex-col items-start gap-1">
      <div
        id={id}
        className={cn(
          "max-w-full whitespace-pre-wrap break-words",
          long && !open && "line-clamp-3",
        )}
      >
        {text}
      </div>
      {long ? (
        <Button
          variant="ghost"
          size="xs"
          className="-ml-2 h-7 font-sans pointer-coarse:h-9"
          aria-expanded={open}
          aria-controls={id}
          onClick={() => setOpen((v) => !v)}
        >
          {open ? "Show less" : "Show all"}
        </Button>
      ) : null}
    </div>
  );
}

const columnHelper = createDataTableColumns<KeystrokeEvent>();

function keystrokeColumns(agentId: string, showCorrected: boolean) {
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
      header: ({ column }) => <DataTableColumnHeader column={column} title="App" />,
      cell: ({ row, table }) => {
        const item = row.original;
        const window = titleRestatesApp(item.window_title, item.app_display, item.exe_name)
          ? null
          : item.window_title;
        return (
          <div className="flex items-start gap-2.5">
            <AppIcon agentId={agentId} exeName={item.exe_name} size={18} />
            <div className="min-w-0">
              <button
                type="button"
                onClick={() => table.setGlobalFilter(item.exe_name ?? "")}
                title={`Only show ${item.exe_name}`}
                className="block max-w-full cursor-pointer truncate text-left hover:underline"
              >
                {prettyAppLabel({ exeName: item.exe_name, appDisplay: item.app_display })}
              </button>
              {window ? (
                <div className="truncate text-[13px] text-muted-foreground" title={window}>
                  {window}
                </div>
              ) : null}
            </div>
          </div>
        );
      },
      meta: { className: "sm:w-64 sm:max-w-64 whitespace-nowrap" },
    }),
    columnHelper.display({
      id: "keys",
      header: "Typed text",
      cell: ({ row }) => (
        <TypedText
          text={
            showCorrected
              ? applyBackspaceCorrection(row.original.keys || "")
              : row.original.keys || ""
          }
        />
      ),
      meta: {
        className: "min-w-64 text-sm whitespace-normal wrap-break-word max-sm:basis-full",
      },
    }),
  ]);
}

const KEYS_PAGE = { limit: 500 };
const NO_KEYSTROKES: KeystrokeEvent[] = [];

function toKeystrokeEvents({ rows }: { rows: KeySession[] }): KeystrokeEvent[] {
  return rows.map((row, i) => ({
    // The keystrokes endpoint returns no per-row id, so the table's row key
    // falls back to the index. Give every row a distinct composite key:
    // an id of 0 here makes every row share the key "0", which React
    // reports as a duplicate-key error and mishandles on re-render.
    id: i + 1,
    exe_name: row.app ?? "—",
    app_display: row.app_display?.trim() ? row.app_display : (row.app ?? "—"),
    window_title: row.window_title ?? "—",
    keys: row.text ?? "",
    timestamp: row.updated_at || row.started_at || "",
    user: row.user ?? null,
  }));
}

export function KeysTab({ agentId, agentInfo }: KeysTabProps) {
  // Typed text reads as typed (backspaces applied); the raw key stream is opt-in.
  const [showRaw, setShowRaw] = useState(false);
  const showCorrected = !showRaw;
  const keysAvailable = capabilityAvailable(agentInfo, "keyboard_monitor");
  const keysQuery = useQuery({
    ...agentQueries.keys(agentId, KEYS_PAGE),
    enabled: keysAvailable,
    select: toKeystrokeEvents,
  });
  const items = keysQuery.data ?? NO_KEYSTROKES;

  const columns = useMemo(() => keystrokeColumns(agentId, showCorrected), [agentId, showCorrected]);
  const table = useDataTable({
    data: items,
    columns,
    initialSorting: [{ id: "timestamp", desc: true }],
    filterFn: matchesKeystroke,
  });

  if (!keysAvailable) {
    return (
      <CapabilityNotice
        info={agentInfo}
        capability="keyboard_monitor"
        title="Keystrokes unavailable"
      />
    );
  }

  return (
    <MonitoringCard
      title="Keystrokes"
      table={table}
      query={keysQuery}
      dayGroupColumn="timestamp"
      empty="No typing recorded yet"
      actions={
        <SegmentToggle<"text" | "keys">
          label="Show"
          value={showRaw ? "keys" : "text"}
          onChange={(next) => setShowRaw(next === "keys")}
          options={[
            { value: "text", label: "Text" },
            { value: "keys", label: "Every key" },
          ]}
        />
      }
    />
  );
}
