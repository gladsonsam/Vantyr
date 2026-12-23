import { useMemo, useState } from "react";
import { ChevronDown } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { DataTableColumnHeader } from "@/components/common/data-table/DataTableColumnHeader";
import {
  DataTableSortSelect,
  type SortChoice,
} from "@/components/common/data-table/DataTableSortSelect";
import { createDataTableColumns } from "@/components/common/data-table/features";
import { useDataTable } from "@/components/common/data-table/useDataTable";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/api";
import { agentKeys, agentQueries } from "@/api/queries/agents";
import type { AgentInfo, AgentSoftwareRow, DashboardRole } from "@/api/types";
import { capabilityAvailable } from "@/features/agent-detail/lib/agentCapabilities";
import { CapabilityNotice } from "@/features/agent-detail/components/CapabilityNotice";
import { MonitoringCard } from "@/features/agent-detail/components/MonitoringCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { SoftwareMark } from "@/features/agent-detail/components/SoftwareMark";
import { toSoftwareItems, type SoftwareItem } from "@/features/agent-detail/lib/softwareList";
import { cn } from "@/lib/utils";

interface SoftwareTabProps {
  agentId: string;
  agentInfo?: AgentInfo | null;
  dashboardRole?: DashboardRole | null;
  onNotifyInfo?: (header: string, content?: string) => void;
  onNotifyError?: (header: string, content?: string) => void;
}

/** "Jun 3" this year, "Jun 3, 2025" before it, from the sort key's `YYYYMMDD`. */
function installedOn(key: string | undefined): string {
  if (!key) return "";
  const date = new Date(Number(key.slice(0, 4)), Number(key.slice(4, 6)) - 1, Number(key.slice(6)));
  return date.toLocaleDateString(undefined, {
    day: "numeric",
    month: "short",
    year: date.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
  });
}

const columnHelper = createDataTableColumns<SoftwareItem>();
const softwareColumns = (agentId: string) =>
  columnHelper.columns([
    columnHelper.accessor("title", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Name" />,
      cell: ({ row }) => (
        <div className="flex items-center gap-3.5" title={row.original.name}>
          <SoftwareMark agentId={agentId} item={row.original} />
          <div className="min-w-0">
            <div className="truncate text-[15px] font-medium">{row.original.title}</div>
            {row.original.publisher ? (
              <div className="truncate text-[13px] text-muted-foreground">
                {row.original.publisher}
              </div>
            ) : null}
          </div>
        </div>
      ),
      // max-w-0: a long name is cut short instead of widening the table.
      meta: { className: "sm:w-3/5 sm:max-w-0 max-sm:order-first max-sm:basis-full" },
    }),
    columnHelper.accessor("version", {
      header: "Version",
      enableSorting: false,
      cell: ({ row }) => row.original.version,
      meta: { className: "whitespace-nowrap max-sm:ml-[50px]" },
    }),
    columnHelper.accessor("installed", {
      header: ({ column }) => <DataTableColumnHeader column={column} title="Installed" />,
      cell: ({ row }) => installedOn(row.original.installed),
      sortDescFirst: true,
      meta: { className: "whitespace-nowrap text-muted-foreground" },
    }),
  ]);

const SORT_CHOICES: SortChoice[] = [
  { id: "installed", desc: true, label: "Newest installed" },
  { id: "installed", desc: false, label: "Oldest installed" },
  { id: "title", desc: false, label: "Name A–Z" },
  { id: "title", desc: true, label: "Name Z–A" },
];

function matchesSoftware(item: SoftwareItem, query: string): boolean {
  const q = query.trim().toLowerCase();
  return [item.name, item.version, item.publisher].some((text) => text.toLowerCase().includes(q));
}

const NO_SOFTWARE: SoftwareItem[] = [];

function toSoftwareInventory(data: {
  rows?: AgentSoftwareRow[];
  last_captured_at?: string | null;
}) {
  return {
    items: toSoftwareItems(data.rows ?? []),
    lastCaptured: data.last_captured_at ?? null,
  };
}

export function SoftwareTab({
  agentId,
  agentInfo,
  dashboardRole = null,
  onNotifyInfo,
  onNotifyError,
}: SoftwareTabProps) {
  const queryClient = useQueryClient();
  const softwareQuery = useQuery({
    ...agentQueries.software(agentId),
    select: toSoftwareInventory,
  });
  const items = softwareQuery.data?.items ?? NO_SOFTWARE;
  const [showParts, setShowParts] = useState(false);
  const [searching, setSearching] = useState(false);
  const lastCaptured = softwareQuery.data?.lastCaptured ?? null;

  const collect = useMutation({
    mutationFn: async () => {
      await api.collectAgentSoftware(agentId);
      onNotifyInfo?.("Refreshing inventory", "Waiting for agent…");
      await new Promise((r) => setTimeout(r, 2500));
      await queryClient.invalidateQueries({ queryKey: agentKeys.software(agentId) });
      onNotifyInfo?.("Inventory updated");
    },
    onError: (e) => onNotifyError?.("Refresh failed", String(e)),
  });

  const canCollect = dashboardRole !== "viewer";
  const softwareAvailable = capabilityAvailable(agentInfo, "software_inventory");

  const apps = useMemo(() => items.filter((item) => !item.part), [items]);
  const parts = items.length - apps.length;
  const columns = useMemo(() => softwareColumns(agentId), [agentId]);
  const table = useDataTable({
    // A search looks through everything.
    data: showParts || searching ? items : apps,
    columns,
    initialSorting: [{ id: "installed", desc: true }],
    filterFn: matchesSoftware,
  });
  const hasSearch = String(table.state.globalFilter ?? "").trim() !== "";
  if (hasSearch !== searching) setSearching(hasSearch);

  if (!softwareAvailable) {
    return (
      <CapabilityNotice
        info={agentInfo}
        capability="software_inventory"
        title="Inventory unavailable"
      />
    );
  }

  return (
    <MonitoringCard
      title="Software"
      table={table}
      query={softwareQuery}
      empty={canCollect ? "Nothing yet. Scan to list the software." : "Nothing yet"}
      refresh={{
        onClick: () => collect.mutate(),
        loading: collect.isPending,
        disabled: !canCollect,
        label: canCollect ? "Scan again" : "Only operators can scan",
      }}
      actions={
        <>
          {lastCaptured ? (
            <span className="text-sm whitespace-nowrap text-muted-foreground max-sm:hidden">
              <TimeAgo iso={lastCaptured} />
            </span>
          ) : null}
          <DataTableSortSelect table={table} choices={SORT_CHOICES} className="w-40 sm:hidden" />
        </>
      }
      footer={
        parts > 0 && !searching ? (
          <div className="px-3 py-2">
            <Button
              variant="ghost"
              className="text-muted-foreground"
              aria-expanded={showParts}
              onClick={() => setShowParts(!showParts)}
            >
              <ChevronDown className={cn("size-4", showParts && "rotate-180")} aria-hidden="true" />
              {showParts ? "Hide" : "Show"} {parts} runtimes and components
            </Button>
          </div>
        ) : null
      }
    />
  );
}
