import { Fragment, type Ref } from "react";
import { cn, fmtDayLabel, parseTimestamp } from "@/lib/utils";
import { useAgentHref } from "@/features/devices/hooks/useAgentHref";
import { AuditRowItem } from "./AuditRowItem";
import type { AuditRow } from "./auditRows";

interface AuditListProps {
  rows: AuditRow[];
  title: string;
  newestFirst: boolean;
  nameOf: (agentId: string | null) => string | null;
  showDevice: boolean;
  /** The rows belong to the previous filter while the new one loads. */
  stale: boolean;
  listRef: Ref<HTMLDivElement>;
}

function dayOf(row: AuditRow): { key: string; label: string } {
  const date = parseTimestamp(row.ts);
  return date
    ? { key: date.toDateString(), label: fmtDayLabel(date) }
    : { key: "unknown", label: "Unknown date" };
}

/** The current page of records under one heading per day. */
export function AuditList({
  rows,
  title,
  newestFirst,
  nameOf,
  showDevice,
  stale,
  listRef,
}: AuditListProps) {
  const agentHref = useAgentHref();
  const days: { key: string; label: string; rows: AuditRow[] }[] = [];
  for (const row of rows) {
    const day = dayOf(row);
    const last = days[days.length - 1];
    if (last?.key === day.key) last.rows.push(row);
    else days.push({ ...day, rows: [row] });
  }
  return (
    <div
      ref={listRef}
      tabIndex={-1}
      aria-busy={stale}
      className={cn("scroll-mt-20 divide-y divide-border/50 outline-none", stale && "opacity-60")}
    >
      {days.map((day) => (
        <Fragment key={day.key}>
          <h3 className="bg-muted/30 px-5 py-1.5 text-xs font-medium text-muted-foreground">
            {day.label}
          </h3>
          <ul
            aria-label={`${title}, ${day.label}, ${newestFirst ? "newest" : "oldest"} first`}
            className="divide-y divide-border/50"
          >
            {day.rows.map((row) => (
              <AuditRowItem
                key={row.id}
                row={row}
                deviceName={nameOf(row.agent_id)}
                deviceHref={row.agent_id ? agentHref(row.agent_id) : null}
                showDevice={showDevice}
              />
            ))}
          </ul>
        </Fragment>
      ))}
    </div>
  );
}
