import { Fragment } from "react";
import { dayKey, formatDayHeading } from "@/features/activity/sessionTimeline";
import type { NetworkEvent } from "@/features/network/runtime/types";
import { cn } from "@/lib/utils";
import { ActivityRow } from "./ActivityRow";
import { QuickRuleButton } from "./QuickRuleButton";

/** Rows show only the time, so each day gets its own heading. */
function eventsByDay(events: NetworkEvent[]) {
  const days: { key: string; label: string; events: NetworkEvent[] }[] = [];
  for (const event of events) {
    const at = new Date(event.at);
    const known = !Number.isNaN(at.getTime());
    const key = known ? dayKey(at) : "unknown";
    const last = days[days.length - 1];
    if (last?.key === key) last.events.push(event);
    else days.push({ key, label: known ? formatDayHeading(key) : "Unknown date", events: [event] });
  }
  return days;
}

/** The DNS query log's rows, the same on the DNS page and on a single device. */
export function ActivityTable({
  events,
  busy,
  canAct,
  oneDevice = false,
}: {
  events: NetworkEvent[];
  busy: boolean;
  /** Show Block and Allow. */
  canAct: boolean;
  /** Every row is the same device: leave its name out, and say that blocking is for all devices. */
  oneDevice?: boolean;
}) {
  const columns = ["Time", "Website", ...(oneDevice ? [] : ["Device"]), "Result"];
  return (
    <div className="overflow-x-auto rounded-xl border border-border" aria-busy={busy}>
      <table className="w-full border-collapse sm:min-w-[520px] text-left">
        <caption className="sr-only">
          DNS lookups, newest first. Expand a website for technical details.
        </caption>
        <thead className="border-b border-border bg-muted/35 text-xs font-medium text-muted-foreground">
          <tr>
            {columns.map((label) => (
              <th
                key={label}
                scope="col"
                // On a phone the device and the result are written under the website instead.
                className={cn(
                  "px-3 py-3 font-medium",
                  (label === "Device" || label === "Result") && "max-sm:hidden",
                )}
              >
                {label}
              </th>
            ))}
            {canAct ? (
              <th scope="col" className="px-3 py-3">
                <span className="sr-only">Actions</span>
              </th>
            ) : null}
          </tr>
        </thead>
        <tbody>
          {eventsByDay(events).map((day) => (
            <Fragment key={day.key}>
              <tr className="border-b border-border/60 bg-muted/20">
                <th
                  scope="colgroup"
                  colSpan={columns.length + (canAct ? 1 : 0)}
                  className="px-3 py-2 text-xs font-medium text-muted-foreground"
                >
                  {day.label}
                </th>
              </tr>
              {day.events.map((event) => (
                <ActivityRow
                  key={event.id}
                  event={event}
                  showDevice={!oneDevice}
                  action={
                    canAct ? <QuickRuleButton event={event} sayForAll={oneDevice} /> : undefined
                  }
                />
              ))}
            </Fragment>
          ))}
        </tbody>
      </table>
    </div>
  );
}
