import { useState } from "react";
import { Eye, GitCompare, Server, Undo2 } from "lucide-react";
import { errorText, isApiError } from "@/api";
import {
  parseReportedRevision,
  usePolicyMutations,
  type GatewayStatus,
} from "@/api/queries/network";
import type { NetworkPolicyVersion } from "@/api/types/network";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { RowActions } from "@/features/network/components/RowActions";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { ConfirmActionDialog } from "@/features/rules/components/ConfirmActionDialog";
import { cn } from "@/lib/utils";
import { Button } from "@vantyr/ui/components/button";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { AssignRevisionDialog } from "./AssignRevisionDialog";
import { CONFLICT_MESSAGE } from "./policyDraft";
import { CompareRevisionDialog, ViewRevisionDialog } from "./PolicyRevisionDialogs";

type Action = "view" | "compare" | "assign" | "rollback";

interface RevisionState {
  label: string;
  tone: string;
  /** Names the gateways behind the state, on hover. */
  gateways?: string;
  problem?: string;
}

/** Where a revision stands. "In use" is what the gateways themselves reported. */
function revisionState(revision: number, statuses: GatewayStatus[]): RevisionState {
  const assigned = statuses.filter((s) => s.desired?.revision === revision);
  const using = statuses.filter(
    (s) => parseReportedRevision(s.observation?.reportedAppliedRevision ?? null) === revision,
  );
  const inUse = new Set(using);
  const names = (list: GatewayStatus[]) => list.map((s) => s.gateway.label).join(", ");
  const failed = assigned.find((s) => s.observation?.reportedFailure);
  if (failed) {
    return {
      label: "Failed",
      tone: "text-destructive",
      problem: `${failed.gateway.label}: ${failed.observation?.reportedFailure}`,
    };
  }
  if (assigned.some((s) => !inUse.has(s)))
    return { label: "Waiting for gateway", tone: "text-warning", gateways: names(assigned) };
  if (assigned.length > 0)
    return { label: "In use", tone: "text-success", gateways: names(assigned) };
  if (using.length > 0)
    return { label: "Being replaced", tone: "text-warning", gateways: names(using) };
  return { label: "Not in use", tone: "text-muted-foreground" };
}

function RevisionRow({
  version,
  latest,
  state,
  onAction,
}: {
  version: NetworkPolicyVersion;
  latest: boolean;
  state: RevisionState;
  onAction: (action: Action) => void;
}) {
  const copyOf = version.rolled_back_from_revision;
  return (
    <TableRow>
      <TableCell className="whitespace-nowrap">
        <span className="font-medium">Revision {version.revision}</span>
        {copyOf === null ? null : (
          <span className="ml-3 hidden text-muted-foreground lg:inline">Copy of {copyOf}</span>
        )}
      </TableCell>
      <TableCell>
        <span className={cn("font-medium whitespace-nowrap", state.tone)} title={state.gateways}>
          {state.label}
        </span>
        {state.problem ? (
          <span className="block text-[0.8125rem] text-destructive">{state.problem}</span>
        ) : null}
      </TableCell>
      <TableCell className="hidden max-w-0 truncate text-muted-foreground sm:table-cell">
        {version.published_by ?? "Unknown"}
      </TableCell>
      <TableCell className="text-right whitespace-nowrap text-muted-foreground">
        <TimeAgo iso={version.published_at} />
      </TableCell>
      <TableCell className="w-px">
        <RowActions
          name={`revision ${version.revision}`}
          actions={[
            { label: "View", icon: <Eye />, onSelect: () => onAction("view") },
            { label: "Compare", icon: <GitCompare />, onSelect: () => onAction("compare") },
            { label: "Assign", icon: <Server />, onSelect: () => onAction("assign") },
            ...(latest
              ? []
              : [{ label: "Roll back", icon: <Undo2 />, onSelect: () => onAction("rollback") }]),
          ]}
        />
      </TableCell>
    </TableRow>
  );
}

/** Newest first. Rolling back copies an old revision into a NEW one; history is never rewritten. */
export function PolicyHistoryCard({
  household,
  versions,
  statuses,
  statesKnown,
  hasMore,
  loadingMore,
  onLoadMore,
  onSaved,
}: {
  household: string;
  versions: NetworkPolicyVersion[];
  statuses: GatewayStatus[];
  /** False when the gateways could not be loaded, so nothing can be said about what is in use. */
  statesKnown: boolean;
  hasMore: boolean;
  loadingMore: boolean;
  onLoadMore: () => void;
  onSaved: (revision: number) => void;
}) {
  const { rollback } = usePolicyMutations(household);
  const [open, setOpen] = useState<{ action: Action; revision: number } | null>(null);
  const latest = versions[0]?.revision;
  const close = () => setOpen(null);

  const rollBack = (source: number) =>
    rollback.mutate(
      {
        source_revision: source,
        ...(latest === undefined ? {} : { expected_revision: latest }),
      },
      { onSuccess: (saved) => onSaved(saved.revision), onSettled: close },
    );

  return (
    <SectionCard rows title="History">
      {rollback.isError ? (
        <p role="alert" className="px-5 py-3 text-sm font-medium text-destructive">
          {rollbackError(rollback.error)}
        </p>
      ) : null}
      {statesKnown ? null : (
        <p role="alert" className="px-5 py-3 text-sm font-medium text-destructive">
          Couldn’t load the gateways, so it isn’t known which revision is in use.
        </p>
      )}
      {versions.length === 0 ? (
        <SectionEmpty>No policies yet</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead>Revision</TableHead>
              <TableHead>State</TableHead>
              <TableHead className="hidden w-1/3 sm:table-cell">Saved by</TableHead>
              <TableHead className="text-right">Saved</TableHead>
              <TableHead>
                <span className="sr-only">Actions</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {versions.map((v) => (
              <RevisionRow
                key={v.revision}
                version={v}
                latest={v.revision === latest}
                state={
                  statesKnown
                    ? revisionState(v.revision, statuses)
                    : { label: "Unknown", tone: "text-muted-foreground" }
                }
                onAction={(action) => setOpen({ action, revision: v.revision })}
              />
            ))}
          </TableBody>
        </Table>
      )}
      {hasMore ? (
        <div className="px-5 py-3 text-center">
          <Button variant="ghost" size="sm" disabled={loadingMore} onClick={onLoadMore}>
            {loadingMore ? "Loading…" : "Load more"}
          </Button>
        </div>
      ) : null}
      {open?.action === "view" ? (
        <ViewRevisionDialog household={household} revision={open.revision} onClose={close} />
      ) : null}
      {open?.action === "compare" ? (
        <CompareRevisionDialog
          household={household}
          revision={open.revision}
          versions={versions}
          onClose={close}
        />
      ) : null}
      {open?.action === "assign" ? (
        <AssignRevisionDialog
          household={household}
          revision={open.revision}
          statuses={statuses}
          onClose={close}
        />
      ) : null}
      <ConfirmActionDialog
        open={open?.action === "rollback"}
        pending={rollback.isPending}
        title={open ? `Roll back to revision ${open.revision}?` : ""}
        confirmLabel="Roll back"
        onClose={close}
        onConfirm={() => {
          if (open) rollBack(open.revision);
        }}
      >
        This saves a copy as a new revision, ready to assign to a gateway.
      </ConfirmActionDialog>
    </SectionCard>
  );
}

function rollbackError(error: unknown): string {
  return isApiError(error) && error.status === 409 ? CONFLICT_MESSAGE : errorText(error);
}
