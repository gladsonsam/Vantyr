import { Fragment, useId, useState } from "react";
import { ChevronDown } from "lucide-react";
import { dayKey, formatDayHeading } from "@/features/activity/sessionTimeline";
import type { ProxyObservation } from "@/features/network/runtime/types";
import { FactsRow } from "@/features/network/activity/FactsRow";
import { useVisibleColumns } from "@/features/network/activity/useVisibleColumns";
import { cn, fmtClock, fmtDateTimePrecise } from "@/lib/utils";
import { proxyReasonText, VISIBILITY_TEXT } from "./proxyHistoryLib";

const CELL = "px-3 py-2.5 first:pl-5 last:pr-5";
/** The reason needs room; on narrower screens it is in the row's details. */
const WIDE_ONLY = "max-lg:hidden";

// On a phone the device and the result are written under the website instead.
const COLUMNS = [
  { label: "Time", className: "w-24 sm:w-28" },
  { label: "Website", className: "" },
  { label: "Device", className: "w-44 max-sm:hidden" },
  { label: "Result", className: "w-24 max-sm:hidden" },
  { label: "Reason", className: cn("w-60", WIDE_ONLY) },
];

/** Turns the ids a request carries into names. */
export interface RequestNames {
  device: (id: string) => string;
  person: (id: string) => string;
}

/** Rows show only the time, so each day gets its own heading. */
function requestsByDay(events: ProxyObservation[]) {
  const days: { key: string; label: string; events: ProxyObservation[] }[] = [];
  for (const event of events) {
    const at = new Date(event.observedAt);
    const known = !Number.isNaN(at.getTime());
    const key = known ? dayKey(at) : "unknown";
    const last = days[days.length - 1];
    if (last?.key === key) last.events.push(event);
    else days.push({ key, label: known ? formatDayHeading(key) : "Unknown date", events: [event] });
  }
  return days;
}

function siteOf(event: ProxyObservation): string {
  return URL.canParse(event.origin) ? new URL(event.origin).hostname : "Unknown website";
}

/** Only what was recorded; a missing fact is left out rather than listed as missing. */
function requestFacts(event: ProxyObservation, names: RequestNames): [string, string][] {
  const facts: [string, string | null | undefined][] = [
    // A connection that was not opened up has no page to show.
    ["Page", event.visibility === "connect" ? null : `${event.origin}${event.path}`],
    ["Reason", proxyReasonText(event.reasonCode, event.filterSource?.sourceId)],
    ["Seen as", VISIBILITY_TEXT[event.visibility]],
    ["Request", event.method],
    ["Reply code", event.responseStatus === null ? null : String(event.responseStatus)],
    ["Block list", event.filterSource?.sourceId],
    ["Signed in as", event.reportedPersonId && names.person(event.reportedPersonId)],
    ["Time", fmtDateTimePrecise(event.observedAt)],
  ];
  return facts.filter((fact): fact is [string, string] => Boolean(fact[1]));
}

function RequestRow({
  event,
  names,
  span,
}: {
  event: ProxyObservation;
  names: RequestNames;
  span: number;
}) {
  const [open, setOpen] = useState(false);
  const detailId = useId();
  const site = siteOf(event);
  const device = names.device(event.deviceId);
  const reason = proxyReasonText(event.reasonCode, event.filterSource?.sourceId);
  const result = (
    <span className={event.allowed ? "text-muted-foreground" : "font-medium text-destructive"}>
      {event.allowed ? "Allowed" : "Blocked"}
    </span>
  );
  return (
    <>
      <tr className="transition-colors duration-100 hover:bg-muted/35">
        <td
          className={cn(CELL, "whitespace-nowrap text-muted-foreground tabular-nums")}
          title={fmtDateTimePrecise(event.observedAt)}
        >
          {fmtClock(event.observedAt)}
        </td>
        <td className={CELL}>
          <button
            type="button"
            className="flex w-full items-center gap-2 rounded-sm text-left font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring"
            aria-expanded={open}
            aria-controls={open ? detailId : undefined}
            onClick={() => setOpen(!open)}
          >
            <span className="min-w-0 truncate" title={site}>
              {site}
            </span>
            <ChevronDown
              aria-hidden
              className={cn("size-3.5 shrink-0 text-muted-foreground", open && "rotate-180")}
            />
          </button>
          <span className="mt-0.5 flex gap-2 text-xs sm:hidden">
            {result}
            <span className="min-w-0 truncate text-muted-foreground">{device}</span>
          </span>
        </td>
        <td className={cn(CELL, "truncate max-sm:hidden")} title={device}>
          {device}
        </td>
        <td className={cn(CELL, "max-sm:hidden")}>{result}</td>
        <td className={cn(CELL, "truncate text-muted-foreground", WIDE_ONLY)} title={reason}>
          {event.allowed ? null : reason}
        </td>
      </tr>
      {open ? <FactsRow id={detailId} span={span} facts={requestFacts(event, names)} /> : null}
    </>
  );
}

/** What the proxy saw, newest first, one line per request. Expanding a row shows the rest. */
export function ProxyRequestsTable({
  events,
  names,
  busy,
}: {
  events: ProxyObservation[];
  names: RequestNames;
  busy: boolean;
}) {
  const span = useVisibleColumns(COLUMNS);
  return (
    <div className="overflow-x-auto" aria-busy={busy}>
      <table className="w-full table-fixed border-collapse text-left text-sm">
        <caption className="sr-only">
          Web requests, newest first. Expand a website for details.
        </caption>
        <thead className="border-b border-border/50 text-xs text-muted-foreground">
          <tr>
            {COLUMNS.map(({ label, className }) => (
              <th key={label} scope="col" className={cn(CELL, "font-medium", className)}>
                {label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody className="divide-y divide-border/50">
          {requestsByDay(events).map((day) => (
            <Fragment key={day.key}>
              <tr className="bg-muted/20">
                <th
                  scope="colgroup"
                  colSpan={span}
                  className="px-5 py-2 text-xs font-medium text-muted-foreground"
                >
                  {day.label}
                </th>
              </tr>
              {day.events.map((event) => (
                <RequestRow key={event.id} event={event} names={names} span={span} />
              ))}
            </Fragment>
          ))}
        </tbody>
      </table>
    </div>
  );
}
