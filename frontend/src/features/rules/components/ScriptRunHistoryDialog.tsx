import { useQuery } from "@tanstack/react-query";
import { errorText } from "@/api";
import { ruleQueries } from "@/api/queries/rules";
import { fmtClock, fmtDateTime } from "@/lib/utils";
import type { ScheduledScript, ScheduledScriptEvent } from "@/api/types";
import { RUN_TONE_CLASS, runStatus } from "../lib/ruleSummary";
import { DayList } from "./DayList";
import { ExpandableText } from "./ExpandableText";
import { HistoryDialog } from "./HistoryDialog";

const NO_EVENTS: ScheduledScriptEvent[] = [];
const HISTORY_LIMIT = 200;
const HISTORY_PAGE = { limit: HISTORY_LIMIT };
const toEvents = (d: { rows: ScheduledScriptEvent[] }) => d.rows;

/** Each run of one script on each device, newest first, with what it printed. */
export function ScriptRunHistoryDialog({
  script,
  onClose,
}: {
  script: ScheduledScript | null;
  onClose: () => void;
}) {
  const query = useQuery({
    ...ruleQueries.scheduledScriptEventsForScript(script?.id ?? 0, HISTORY_PAGE),
    enabled: script !== null,
    select: toEvents,
  });
  const events = query.data ?? NO_EVENTS;
  const error = query.isError ? errorText(query.error) : null;
  const count = events.length;

  return (
    <HistoryDialog
      open={script !== null}
      title={`${script?.name ?? ""} runs`}
      note={count >= HISTORY_LIMIT ? `Showing the latest ${HISTORY_LIMIT}` : undefined}
      loading={query.isPending && script !== null}
      error={error}
      errorPrefix="Couldn’t load this script’s runs"
      empty={count === 0}
      emptyText="No runs yet"
      onRetry={() => void query.refetch()}
      onClose={onClose}
    >
      <DayList
        label="Runs of this script"
        items={events}
        timeOf={(row) => row.expected_fire_time}
        renderRow={(row) => <RunRow key={`${row.agent_id}-${row.expected_fire_time}`} row={row} />}
      />
    </HistoryDialog>
  );
}

function RunRow({ row }: { row: ScheduledScriptEvent }) {
  const status = runStatus(row.status);
  return (
    <li className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] items-start gap-x-4 gap-y-1 px-5 py-2.5 text-sm">
      <span className="truncate font-medium">{row.agent_name || "Unknown device"}</span>
      <span className={`truncate ${RUN_TONE_CLASS[status.tone]}`}>{status.label}</span>
      <time
        dateTime={row.expected_fire_time}
        title={fmtDateTime(row.expected_fire_time)}
        className="text-muted-foreground tabular-nums"
      >
        {fmtClock(row.expected_fire_time)}
      </time>
      {row.output && (
        <div className="col-span-3 min-w-0 text-muted-foreground">
          <ExpandableText text={row.output} />
        </div>
      )}
    </li>
  );
}
