import type { UseQueryResult } from "@tanstack/react-query";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import type {
  AlertCursor,
  AlertHistoryRow,
  NetworkAlertMatch,
} from "@/api/endpoints/networkAlerts";
import { RetryButton } from "@/components/common/ActionNotice";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";

export interface AlertHistory {
  rows: AlertHistoryRow[];
  next: AlertCursor | null;
  storage?: {
    skipped_observations: number;
    skipped_saturated: boolean;
    last_skipped_at: string | null;
  };
}

const MUTED = "text-muted-foreground";
const FAILED = { label: "Failed", tone: "text-destructive" };

/** Whether the notification went out. "Sent" is as far as the push service can tell. */
function deliveryState(delivery: NetworkAlertMatch["delivery"]) {
  if (!delivery) return null;
  if (delivery.browsers_pending || delivery.pending || delivery.retryable)
    return { label: "Sending", tone: MUTED };
  const stopped = delivery.browsers_failed || delivery.browsers_cancelled;
  if (delivery.browsers_accepted)
    return stopped
      ? { label: "Partly sent", tone: "text-warning" }
      : { label: "Sent", tone: MUTED };
  if (delivery.browsers_failed || delivery.terminal) return FAILED;
  return delivery.browsers_cancelled ? { label: "Cancelled", tone: MUTED } : null;
}

const RESULT: Record<NetworkAlertMatch["decision"], { label: string; tone: string }> = {
  blocked: { label: "Blocked", tone: "font-medium text-destructive" },
  allowed: { label: "Allowed", tone: MUTED },
  unknown: { label: "Unknown", tone: MUTED },
};

function MatchRow({ match }: { match: NetworkAlertMatch }) {
  const result = RESULT[match.decision];
  const delivery = deliveryState(match.delivery);
  return (
    <TableRow>
      <TableCell className="max-w-0 truncate font-medium" title={match.observation.host}>
        {match.observation.host}
      </TableCell>
      <TableCell className={result.tone}>{result.label}</TableCell>
      <TableCell className="max-w-48 truncate text-muted-foreground max-sm:hidden">
        {match.rule_name}
      </TableCell>
      <TableCell className={delivery?.tone}>
        <span className="max-sm:sr-only">{delivery?.label}</span>
      </TableCell>
      <TableCell className="text-right whitespace-nowrap text-muted-foreground">
        <TimeAgo iso={match.observed_at} />
      </TableCell>
    </TableRow>
  );
}

function MatchesTable({ rows }: { rows: AlertHistoryRow[] }) {
  return (
    <Table className="[&_td]:px-5 [&_th]:px-5">
      <TableHeader>
        <TableRow className="hover:bg-transparent">
          <TableHead className="w-full">Website</TableHead>
          <TableHead>Result</TableHead>
          <TableHead className="max-sm:hidden">Alert</TableHead>
          <TableHead>
            <span className="max-sm:sr-only">Notification</span>
          </TableHead>
          <TableHead className="text-right">When</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {rows.map((row) =>
          row.state === "unreadable" ? (
            <TableRow key={row.id}>
              <TableCell colSpan={5} className="text-muted-foreground">
                This one couldn’t be read
              </TableCell>
            </TableRow>
          ) : (
            <MatchRow key={row.history.id} match={row.history} />
          ),
        )}
      </TableBody>
    </Table>
  );
}

function MatchesBody({ history }: { history: UseQueryResult<AlertHistory> }) {
  if (history.isPending)
    return (
      <div className="flex justify-center py-8">
        <Spinner />
      </div>
    );
  return (
    <>
      {history.isError ? (
        <div role="alert" className="flex items-center gap-3 px-5 py-4 text-sm text-destructive">
          Couldn’t load the matches.
          <RetryButton onClick={() => void history.refetch()} />
        </div>
      ) : null}
      {history.data?.rows.length === 0 ? <SectionEmpty>No matches</SectionEmpty> : null}
      {history.data?.rows.length ? <MatchesTable rows={history.data.rows} /> : null}
    </>
  );
}

/** What set off an alert, newest first, a page at a time. */
export function AlertMatches({
  history,
  cursor,
  onCursor,
  onRefresh,
}: {
  history: UseQueryResult<AlertHistory>;
  cursor: AlertCursor | null;
  onCursor: (cursor: AlertCursor | null) => void;
  onRefresh: () => void;
}) {
  const skipped = history.data?.storage?.skipped_observations ?? 0;
  const next = history.data?.next ?? null;
  return (
    <SectionCard
      rows
      title="Recent matches"
      action={<RefreshButton loading={history.isFetching} onClick={onRefresh} />}
    >
      {skipped > 0 ? (
        <p role="status" className="px-5 py-3 text-sm text-warning">
          {history.data?.storage?.skipped_saturated ? "At least " : ""}
          {skipped.toLocaleString()} lookups weren’t checked because alert storage was full.
        </p>
      ) : null}
      <MatchesBody history={history} />
      {cursor || next ? (
        <div className="flex justify-end gap-2 px-5 py-3">
          {cursor ? (
            <Button variant="ghost" size="sm" onClick={() => onCursor(null)}>
              Newest
            </Button>
          ) : null}
          {next ? (
            <Button variant="outline" size="sm" onClick={() => onCursor(next)}>
              Older
            </Button>
          ) : null}
        </div>
      ) : null}
    </SectionCard>
  );
}
