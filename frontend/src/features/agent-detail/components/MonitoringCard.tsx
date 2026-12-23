import type { ReactNode } from "react";
import type { RowData } from "@tanstack/react-table";
import { Search } from "lucide-react";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionCard } from "@/components/common/SectionCard";
import { DataTable } from "@/components/common/data-table/DataTable";
import { DataTablePagination } from "@/components/common/data-table/DataTablePagination";
import type { DataTableInstance } from "@/components/common/data-table/useDataTable";

/** Row action button: always reachable by keyboard and touch, revealed on row hover for mouse users. */
export const ROW_ACTIONS_CLASS =
  "flex shrink-0 items-center gap-0.5 transition-opacity duration-100 focus-within:opacity-100 pointer-fine:opacity-0 pointer-fine:group-hover/row:opacity-100";
export const ROW_ACTION_BUTTON_CLASS =
  "text-muted-foreground hover:text-foreground max-sm:size-9 pointer-coarse:size-9";

/** The one frame of every recorded list: title, search and refresh on top, the table, then its pages. */
export function MonitoringCard<TData extends RowData>({
  title,
  table,
  query,
  empty,
  dayGroupColumn,
  refresh,
  actions,
  footer,
  children,
}: {
  title: ReactNode;
  table: DataTableInstance<TData>;
  query: { isError: boolean; isFetching: boolean; refetch: () => unknown };
  /** What the list says before anything was recorded. */
  empty: string;
  dayGroupColumn?: string;
  /** For a refresh that does more than reload ("Scan again"). */
  refresh?: { onClick: () => void; loading: boolean; disabled: boolean; label: string };
  /** Extra controls beside the search. */
  actions?: ReactNode;
  /** Under the rows, before the pages. */
  footer?: ReactNode;
  /** Dialogs that belong to the rows. */
  children?: ReactNode;
}) {
  const search = String(table.state.globalFilter ?? "");
  const name = typeof title === "string" ? title.toLowerCase() : "list";
  if (query.isError)
    return (
      <ActionNotice
        title={`Couldn’t load ${name}`}
        action={<RetryButton onClick={() => void query.refetch()} />}
      />
    );
  return (
    <SectionCard
      rows
      title={title}
      action={
        <>
          {actions}
          <InputGroup className="h-8 w-52">
            <InputGroupAddon>
              <Search />
            </InputGroupAddon>
            <InputGroupInput
              type="search"
              aria-label={`Search ${name}`}
              placeholder="Search"
              value={search}
              onChange={(event) => table.setGlobalFilter(event.target.value)}
            />
          </InputGroup>
          <RefreshButton
            onClick={refresh?.onClick ?? (() => void query.refetch())}
            loading={refresh?.loading || query.isFetching}
            disabled={refresh?.disabled}
            label={refresh?.label}
          />
        </>
      }
    >
      <div className="px-1">
        <DataTable
          dayGroupColumn={dayGroupColumn}
          table={table}
          loading={query.isFetching}
          emptyText={search ? "No matches" : empty}
        />
      </div>
      {footer}
      <div className="px-5 empty:hidden">
        <DataTablePagination table={table} />
      </div>
      {children}
    </SectionCard>
  );
}
