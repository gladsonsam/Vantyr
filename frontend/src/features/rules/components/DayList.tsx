import type { ReactNode } from "react";
import { fmtDayLabel, parseTimestamp } from "@/lib/utils";

function dayOf(time: string): { key: string; label: string } {
  const date = parseTimestamp(time);
  return date
    ? { key: date.toDateString(), label: fmtDayLabel(date) }
    : { key: "unknown", label: "Unknown date" };
}

/** Rows under one heading per day, so each row only needs its clock time. Items must already be in time order. */
export function DayList<T>({
  label,
  items,
  timeOf,
  renderRow,
}: {
  label: string;
  items: readonly T[];
  timeOf: (item: T) => string;
  renderRow: (item: T) => ReactNode;
}) {
  const days: { key: string; label: string; items: T[] }[] = [];
  for (const item of items) {
    const day = dayOf(timeOf(item));
    const last = days[days.length - 1];
    if (last?.key === day.key) last.items.push(item);
    else days.push({ ...day, items: [item] });
  }
  return (
    <div className="divide-y divide-border/50">
      {days.map((day) => (
        <section key={day.key} aria-label={day.label}>
          <h4 className="border-b border-border/50 bg-muted/30 px-5 py-1.5 text-xs font-medium text-muted-foreground">
            {day.label}
          </h4>
          <ul aria-label={`${label}, ${day.label}`} className="divide-y divide-border/50">
            {day.items.map(renderRow)}
          </ul>
        </section>
      ))}
    </div>
  );
}
