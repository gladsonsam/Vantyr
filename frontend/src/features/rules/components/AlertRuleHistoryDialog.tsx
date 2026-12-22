import { useState } from "react";
import { ScreenshotDialog } from "@/components/common/ScreenshotDialog";
import { fmtClock, fmtDateTime } from "@/lib/utils";
import type { AlertRule } from "@/api/types";
import type { AlertRuleHistoryRow } from "../hooks/useAlertRuleHistory";
import { useAgentHref } from "@/features/devices/hooks/useAgentHref";
import { ruleTitle } from "../lib/alertRuleSummary";
import { DayList } from "./DayList";
import { EventActions } from "./EventActions";
import { ExpandableText } from "./ExpandableText";
import { HistoryDialog } from "./HistoryDialog";

/** Trigger history of one alert rule, with a screenshot preview for events that captured one. */
export function AlertRuleHistoryDialog({
  rule,
  events,
  loading,
  error,
  truncated,
  onRetry,
  onClose,
}: {
  rule: AlertRule | null;
  events: AlertRuleHistoryRow[];
  loading: boolean;
  /** Why the history could not be loaded, when it could not. */
  error: string | null;
  /** The list stops at the newest events; older ones exist. */
  truncated: boolean;
  onRetry: () => void;
  onClose: () => void;
}) {
  const [previewEventId, setPreviewEventId] = useState<number | null>(null);
  const agentHref = useAgentHref();

  return (
    <>
      <HistoryDialog
        open={rule !== null}
        title={`${rule ? ruleTitle(rule) : ""} history`}
        note={truncated ? `Showing the latest ${events.length}` : undefined}
        loading={loading}
        error={error}
        errorPrefix="Couldn’t load this rule’s history"
        empty={events.length === 0}
        emptyText="No alerts yet"
        onRetry={onRetry}
        onClose={onClose}
      >
        <DayList
          label="Alerts raised by this rule"
          items={events}
          timeOf={(row) => row.created_at}
          renderRow={(row) => (
            <HistoryRow
              key={row.id}
              row={row}
              activityHref={
                row.agent_id
                  ? agentHref(row.agent_id, {
                      search: `?tab=activity&at=${encodeURIComponent(row.created_at)}`,
                    })
                  : null
              }
              onScreenshot={setPreviewEventId}
            />
          )}
        />
      </HistoryDialog>
      <ScreenshotDialog eventId={previewEventId} onClose={() => setPreviewEventId(null)} />
    </>
  );
}

function HistoryRow({
  row,
  activityHref,
  onScreenshot,
}: {
  row: AlertRuleHistoryRow;
  /** The device's Agent tab at this alert, once the device is known. */
  activityHref: string | null;
  onScreenshot: (eventId: number) => void;
}) {
  const when = fmtDateTime(row.created_at);
  const agentName = row.agent_name || "Unknown device";
  return (
    <li className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.5fr)_auto_4rem] items-center gap-x-4 px-5 py-2 text-sm">
      <span className="truncate font-medium">{agentName}</span>
      <div className="min-w-0 text-muted-foreground">
        {row.snippet && <ExpandableText text={row.snippet} />}
      </div>
      <time dateTime={row.created_at} title={when} className="text-muted-foreground tabular-nums">
        {fmtClock(row.created_at)}
      </time>
      <EventActions
        when={when}
        agentName={agentName}
        screenshotId={row.has_screenshot ? row.id : undefined}
        screenshotMissing={row.screenshot_requested}
        activityHref={activityHref}
        onScreenshot={onScreenshot}
      />
    </li>
  );
}
