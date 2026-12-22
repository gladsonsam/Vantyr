import { useQuery } from "@tanstack/react-query";
import { errorText } from "@/api";
import { ruleQueries } from "@/api/queries/rules";
import { fmtClock, fmtDateTime } from "@/lib/utils";
import type { AppBlockEvent, AppBlockRule } from "@/api/types";
import { appBlockTitle } from "../hooks/useAppBlockMutations";
import { DayList } from "./DayList";
import { HistoryDialog } from "./HistoryDialog";

const NO_EVENTS: AppBlockEvent[] = [];
const HISTORY_LIMIT = 200;
const HISTORY_PAGE = { limit: HISTORY_LIMIT };
const toEvents = (d: { rows: AppBlockEvent[] }) => d.rows;

/** Each time one app block rule closed an app on a device, newest first. */
export function AppBlockHistoryDialog({
  rule,
  onClose,
}: {
  rule: AppBlockRule | null;
  onClose: () => void;
}) {
  const historyQuery = useQuery({
    ...ruleQueries.appBlockEventsForRule(rule?.id ?? 0, HISTORY_PAGE),
    enabled: rule !== null,
    select: toEvents,
  });
  const events = historyQuery.data ?? NO_EVENTS;
  const error = historyQuery.isError ? errorText(historyQuery.error) : null;
  const count = events.length;

  return (
    <HistoryDialog
      open={rule !== null}
      title={`${rule ? appBlockTitle(rule) : ""} history`}
      note={count >= HISTORY_LIMIT ? `Showing the latest ${HISTORY_LIMIT}` : undefined}
      loading={historyQuery.isPending && rule !== null}
      error={error}
      errorPrefix="Couldn’t load this rule’s history"
      empty={count === 0}
      emptyText="Nothing closed yet"
      onRetry={() => void historyQuery.refetch()}
      onClose={onClose}
    >
      <DayList
        label="Apps closed by this rule"
        items={events}
        timeOf={(row) => row.killed_at}
        renderRow={(row) => (
          <li
            key={row.id}
            className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] items-center gap-x-4 px-5 py-2.5 text-sm"
          >
            <span className="truncate font-medium" title={row.exe_name}>
              {row.exe_name}
            </span>
            <span className="truncate text-muted-foreground">
              {row.agent_name || "Unknown device"}
            </span>
            <time
              dateTime={row.killed_at}
              title={fmtDateTime(row.killed_at)}
              className="text-muted-foreground tabular-nums"
            >
              {fmtClock(row.killed_at)}
            </time>
          </li>
        )}
      />
    </HistoryDialog>
  );
}
