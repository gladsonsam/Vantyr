import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Skeleton } from "@vantyr/ui/components/skeleton";
import { errorText } from "@/api";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { ListPagination } from "@/components/common/ListPagination";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { AuditList } from "./AuditList";
import { AuditToolbar } from "./AuditToolbar";
import { AUDIT_LIMIT, type AuditScope } from "./auditRows";
import { emptyMessage } from "./auditEmpty";
import { useAuditView } from "./useAuditView";

interface AuditTabProps {
  /** When set, only rows for this agent (same API as global log). */
  agentId?: string;
  /** Accessible name of the list (default: Audit log). */
  title?: string;
}

/** The audit log in one card: filters in its first row, then the records by day and paging. */
export function AuditTab({ agentId, title = "Audit log" }: AuditTabProps) {
  const [scope, setScope] = useState<AuditScope>("all");
  const view = useAuditView(agentId, scope);
  const { auditQuery, filters } = view;
  const retry = () => void auditQuery.refetch();
  const failure = auditQuery.isError ? errorText(auditQuery.error) : null;

  return (
    <SectionCard rows label={title}>
      <AuditToolbar
        // One device's log only holds what was done to it, so sign-ins don't need separating out.
        scope={agentId ? undefined : scope}
        onScope={setScope}
        query={filters.query}
        onQuery={filters.setQuery}
        status={filters.status}
        onStatus={filters.setStatus}
        showSystem={filters.showSystem}
        onShowSystem={filters.setShowSystem}
        newestFirst={filters.newestFirst}
        onToggleOrder={filters.toggleOrder}
        refreshing={auditQuery.isFetching}
        onRefresh={retry}
      />
      {/* The filters stay reachable: the failure may belong to the one just chosen. */}
      {failure && (
        <div className="px-5 py-4">
          <ActionNotice
            title={`Couldn’t ${auditQuery.data ? "refresh" : "load"} the audit log`}
            action={<RetryButton onClick={retry} />}
          >
            {failure}
          </ActionNotice>
        </div>
      )}
      <AuditRecords view={view} title={title} forDevice={Boolean(agentId)} />
      {view.rows.length >= AUDIT_LIMIT && view.page === view.pages && (
        <SectionEmpty>Only the latest {AUDIT_LIMIT} entries are listed</SectionEmpty>
      )}
      <ListPagination page={view.page} pages={view.pages} onPageChange={view.goToPage} />
    </SectionCard>
  );
}

function AuditRecords({
  view,
  title,
  forDevice,
}: {
  view: ReturnType<typeof useAuditView>;
  title: string;
  forDevice: boolean;
}) {
  const { auditQuery } = view;
  if (auditQuery.isPending) {
    return <Skeleton aria-label="Loading audit log" className="h-64 w-full rounded-none" />;
  }
  if (!auditQuery.data) return null;
  if (view.matching.length === 0) return <NoRecords view={view} />;
  return (
    <AuditList
      rows={view.shown}
      title={title}
      newestFirst={view.filters.newestFirst}
      nameOf={view.nameOf}
      showDevice={!forDevice}
      stale={auditQuery.isPlaceholderData}
      listRef={view.listRef}
    />
  );
}

/** The one control that brings records back, for whatever narrowed the list. */
function wayBack({ filters, hiddenSystem }: ReturnType<typeof useAuditView>) {
  if (filters.query.trim()) return { label: "Clear search", run: () => filters.setQuery("") };
  if (filters.status !== "all")
    return { label: "Show all outcomes", run: () => filters.setStatus("all") };
  if (hiddenSystem > 0)
    return { label: "Show system activity", run: () => filters.setShowSystem(true) };
  return null;
}

/** Why nothing is listed. */
function NoRecords({ view }: { view: ReturnType<typeof useAuditView> }) {
  const { query, status } = view.filters;
  const action = wayBack(view);
  return (
    <div
      role="status"
      className="flex flex-col items-center gap-3 px-5 py-8 text-sm text-muted-foreground"
    >
      {emptyMessage({ query, status, hiddenSystem: view.hiddenSystem })}
      {action && (
        <Button variant="outline" size="sm" onClick={action.run}>
          {action.label}
        </Button>
      )}
    </div>
  );
}
