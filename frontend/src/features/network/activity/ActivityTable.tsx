import { Fragment, useState } from "react";
import { dayKey, formatDayHeading } from "@/features/activity/sessionTimeline";
import { useOptionalDnsManagement } from "@/features/network/dns/useDnsConfig";
import type { NetworkEvent } from "@/features/network/runtime/types";
import { cn } from "@/lib/utils";
import { ActivityRow, CELL, WIDE_ONLY } from "./ActivityRow";
import { groupEvents } from "./groupEvents";
import { QuickRuleButton } from "./QuickRuleButton";
import { useVisibleColumns } from "./useVisibleColumns";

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

/** The names of the household's block lists and apps, so a row never shows a machine id. */
function useSourceNames(): Map<string, string> {
  const config = useOptionalDnsManagement()?.desired?.config;
  return new Map([
    ...(config?.sources ?? []).map((list) => [list.id, list.metadata.title] as const),
    ...(config?.catalog?.services ?? []).map((app) => [app.id, app.label] as const),
  ]);
}

const ACTIONS = { label: "Actions", className: "w-44 max-sm:hidden" };
// On a phone the website gets the whole width: the rest is written under it or in its details.
const COLUMNS = [
  { label: "Time", className: "w-24 max-sm:hidden" },
  { label: "Website", className: "" },
  { label: "Device", className: "w-44 max-sm:hidden" },
  { label: "Result", className: "w-24 max-sm:hidden" },
  { label: "Reason", className: cn("w-52", WIDE_ONLY) },
];

/**
 * The DNS query log's rows, the same on the DNS page and on a single device. It has no frame of its
 * own: put it in a `SectionCard rows`.
 */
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
  const names = useSourceNames();
  // Ids of lookups whose line is open. A line can gain and lose lookups while it is read.
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  const toggle = (ids: string[], open: boolean) =>
    setOpened((current) => {
      const next = new Set(current);
      for (const id of ids) {
        if (open) next.add(id);
        else next.delete(id);
      }
      return next;
    });
  const columns = [
    ...COLUMNS.filter((column) => !oneDevice || column.label !== "Device"),
    ...(canAct ? [ACTIONS] : []),
  ];
  const span = useVisibleColumns(columns);
  return (
    <div className="overflow-x-auto" aria-busy={busy}>
      <table className="w-full table-fixed border-collapse text-left text-sm">
        <caption className="sr-only">
          DNS lookups, newest first. Expand a website for technical details.
        </caption>
        <thead className="max-sm:hidden border-b border-border/50 text-xs text-muted-foreground">
          <tr>
            {columns.map(({ label, className }) => (
              <th key={label} scope="col" className={cn(CELL, "font-medium", className)}>
                {label === ACTIONS.label ? <span className="sr-only">{label}</span> : label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody className="divide-y divide-border/50">
          {eventsByDay(events).map((day) => (
            <Fragment key={day.key}>
              <tr className="bg-muted/20">
                <th
                  scope="colgroup"
                  colSpan={span}
                  className="px-5 py-2 text-xs max-sm:px-4 font-medium text-muted-foreground"
                >
                  {day.label}
                </th>
              </tr>
              {groupEvents(day.events).map((group) => {
                const ids = group.events.map((event) => event.id);
                const open = ids.some((id) => opened.has(id));
                return (
                  <ActivityRow
                    // The oldest lookup: new ones join the line at its other end.
                    key={ids[ids.length - 1]}
                    group={group}
                    open={open}
                    onToggle={() => toggle(ids, !open)}
                    names={names}
                    columns={span}
                    showDevice={!oneDevice}
                    action={
                      canAct ? (
                        <QuickRuleButton event={group.events[0]} sayForAll={oneDevice} />
                      ) : undefined
                    }
                  />
                );
              })}
            </Fragment>
          ))}
        </tbody>
      </table>
    </div>
  );
}
