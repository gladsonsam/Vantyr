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
import { installDateSortKey } from "@/lib/utils";

type SoftwareRow = AgentSoftwareRow & {
  /** `YYYYMMDD`, or undefined when unknown so undated rows sort last. */
  install_date_sort: string | undefined;
  /** Stable string for table sort (publisher may be null from API). */
  publisher_sort: string;
};

interface SoftwareTabProps {
  agentId: string;
  agentInfo?: AgentInfo | null;
  dashboardRole?: DashboardRole | null;
  onNotifyInfo?: (header: string, content?: string) => void;
  onNotifyError?: (header: string, content?: string) => void;
}

/** "Jun 3, 2026" from the sort key's `YYYYMMDD`. */
function installedOn(key: string | undefined): string {
  if (!key) return "";
  const date = new Date(Number(key.slice(0, 4)), Number(key.slice(4, 6)) - 1, Number(key.slice(6)));
  return date.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}

const columnHelper = createDataTableColumns<SoftwareRow>();
const columns = columnHelper.columns([
  columnHelper.accessor("name", {
    header: ({ column }) => <DataTableColumnHeader column={column} title="Name" />,
    cell: ({ row }) => (
      <span className="block truncate" title={row.original.name}>
        {row.original.name}
      </span>
    ),
    // max-w-0 + w-full: the name takes the leftover width, instead of one long name widening the table.
    meta: { className: "font-medium sm:w-full sm:max-w-0 max-sm:order-first max-sm:basis-full" },
  }),
  columnHelper.accessor("version", {
    header: "Version",
    enableSorting: false,
    cell: ({ row }) => row.original.version,
    meta: {
      className: "whitespace-nowrap text-muted-foreground tabular-nums",
      label: "Version",
    },
  }),
  columnHelper.accessor("publisher_sort", {
    header: ({ column }) => <DataTableColumnHeader column={column} title="Publisher" />,
    cell: ({ row }) => (
      <span className="block truncate" title={row.original.publisher ?? undefined}>
        {row.original.publisher}
      </span>
    ),
    meta: { className: "max-w-56 text-muted-foreground" },
  }),
  columnHelper.accessor("install_date_sort", {
    header: ({ column }) => <DataTableColumnHeader column={column} title="Installed" />,
    cell: ({ row }) => installedOn(row.original.install_date_sort),
    sortDescFirst: true,
    meta: {
      className: "whitespace-nowrap text-muted-foreground tabular-nums",
      label: "Installed",
    },
  }),
]);

const SORT_CHOICES: SortChoice[] = [
  { id: "install_date_sort", desc: true, label: "Newest installed" },
  { id: "install_date_sort", desc: false, label: "Oldest installed" },
  { id: "name", desc: false, label: "Name A–Z" },
  { id: "name", desc: true, label: "Name Z–A" },
  { id: "publisher_sort", desc: false, label: "Publisher A–Z" },
];

function matchesSoftware(item: SoftwareRow, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  return (
    item.name.toLowerCase().includes(q) ||
    (item.version ?? "").toLowerCase().includes(q) ||
    (item.publisher ?? "").toLowerCase().includes(q)
  );
}

const NO_SOFTWARE: SoftwareRow[] = [];

function toSoftwareInventory(data: {
  rows?: AgentSoftwareRow[];
  last_captured_at?: string | null;
}) {
  return {
    rows: (data.rows ?? []).map((r): SoftwareRow => ({
      ...r,
      install_date_sort: installDateSortKey(r.install_date ?? null),
      publisher_sort: r.publisher ?? "",
    })),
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
  const rows = softwareQuery.data?.rows ?? NO_SOFTWARE;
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

  const table = useDataTable({
    data: rows,
    columns,
    initialSorting: [{ id: "install_date_sort", desc: true }],
    filterFn: matchesSoftware,
  });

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
    />
  );
}
