import { useId, useState } from "react";
import { ChevronDown } from "lucide-react";
import type { NetworkAuditRow } from "@/api/types";
import { auditTone, type AuditTone } from "@/features/logs/auditActions";
import { formatAuditDetail } from "@/features/logs/auditDetail";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { HouseholdNames } from "@/features/network/components/useHouseholdNames";
import { cn, fmtDateTime } from "@/lib/utils";
import { actionText, rowFacts } from "./networkAuditText";

const TONE_CLASS: Record<AuditTone, string> = {
  ok: "text-muted-foreground",
  failed: "text-destructive",
  rejected: "text-warning",
};
const TONE_LABEL: Record<AuditTone, string> = {
  ok: "Succeeded",
  failed: "Failed",
  rejected: "Rejected",
};

/** Phones show what and when; the rest drops to the line below. */
const FACT = "order-last col-span-3 min-w-0 truncate md:order-none md:col-span-1";

/** One recorded change on one line: what, about what, who, when. Pressing it opens the full record. */
export function AuditRow({ row, names }: { row: NetworkAuditRow; names: HouseholdNames }) {
  const detailId = useId();
  const [open, setOpen] = useState(false);
  const tone = auditTone(row.status);
  const facts = rowFacts(row, names);
  return (
    <li>
      <div className="relative grid grid-cols-[minmax(0,1fr)_auto_1rem] items-center gap-x-4 gap-y-0.5 px-5 py-2.5 text-sm hover:bg-muted/40 md:grid-cols-[minmax(0,1.2fr)_minmax(0,1.2fr)_minmax(0,0.8fr)_6rem_1rem]">
        <button
          type="button"
          aria-expanded={open}
          aria-controls={open ? detailId : undefined}
          onClick={() => setOpen((value) => !value)}
          // The whole row is the target.
          className="min-w-0 truncate text-left font-medium outline-none after:absolute after:inset-0 focus-visible:after:ring-2 focus-visible:after:ring-ring/50 focus-visible:after:ring-inset"
        >
          {actionText(row.action)}
          <span className="sr-only">, {TONE_LABEL[tone]}</span>
        </button>
        <span
          className={cn(FACT, TONE_CLASS[tone], facts.length === 0 && "max-md:hidden")}
          title={facts.join(", ") || undefined}
        >
          {facts.map((fact) => (
            <span key={fact} className="mr-3">
              {fact}
            </span>
          ))}
        </span>
        <span className={cn(FACT, "text-muted-foreground")} title={row.actor}>
          {row.actor}
        </span>
        <span className="text-right whitespace-nowrap text-muted-foreground">
          <TimeAgo iso={row.ts} />
        </span>
        <ChevronDown
          aria-hidden
          className={cn("size-4 text-muted-foreground", open && "rotate-180")}
        />
      </div>
      {open ? <AuditRowDetails id={detailId} row={row} /> : null}
    </li>
  );
}

function AuditRowDetails({ id, row }: { id: string; row: NetworkAuditRow }) {
  const facts = [
    { label: "When", value: fmtDateTime(row.ts) },
    ...(row.client_ip ? [{ label: "From", value: row.client_ip }] : []),
    ...formatAuditDetail(row.action, row.detail).pairs,
    { label: "Entry", value: String(row.id) },
  ];
  return (
    <dl
      id={id}
      className="grid gap-x-6 gap-y-1.5 px-5 pt-1 pb-4 text-[0.8125rem] sm:grid-cols-[max-content_minmax(0,1fr)]"
    >
      {facts.map((fact) => (
        <div key={fact.label} className="contents">
          <dt className="text-muted-foreground">{fact.label}</dt>
          <dd className="min-w-0 [overflow-wrap:anywhere]">{fact.value}</dd>
        </div>
      ))}
    </dl>
  );
}
