import { useId, useState } from "react";
import { Link } from "react-router-dom";
import { ChevronDown } from "lucide-react";
import { cn, fmtClock, fmtDateTime } from "@/lib/utils";
import { auditTone, formatAuditAction, type AuditTone } from "./auditActions";
import { auditFacts, formatAuditDetail } from "./auditDetail";
import type { AuditRow } from "./auditRows";

interface AuditRowItemProps {
  row: AuditRow;
  /** The device's name when the fleet knows it, else null. */
  deviceName: string | null;
  /** The device's page, once the device is known. */
  deviceHref: string | null;
  /** Show the device; false inside one device's own log. */
  showDevice: boolean;
}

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

/** Phones show the action and time; the other facts drop to the line below. */
const ROW_GRID =
  "relative grid grid-cols-[minmax(0,1fr)_auto_1rem] items-center gap-x-4 gap-y-0.5 px-5 py-2.5 text-sm transition-colors hover:bg-muted/40";
const FACT = "order-last col-span-3 min-w-0 truncate md:order-none md:col-span-1";

/** Sign-ins are recorded under the actor "auth"; the person is in the detail. */
function whoOf(row: AuditRow): string {
  if (row.actor !== "auth") return row.actor;
  const { username } = row.detail ?? {};
  return typeof username === "string" ? username : "";
}

/** One recorded action on one line; pressing it opens everything the record holds. */
export function AuditRowItem({ row, deviceName, deviceHref, showDevice }: AuditRowItemProps) {
  const detailId = useId();
  const [open, setOpen] = useState(false);
  const tone = auditTone(row.status);
  const who = whoOf(row);
  const facts = auditFacts(row.status, row.detail).filter((fact) => fact !== who);

  return (
    <li>
      <div
        className={cn(
          ROW_GRID,
          showDevice
            ? "md:grid-cols-[minmax(0,1.1fr)_minmax(0,1.5fr)_minmax(0,0.6fr)_minmax(0,0.8fr)_4.5rem_1rem]"
            : "md:grid-cols-[minmax(0,1.1fr)_minmax(0,1.5fr)_minmax(0,0.7fr)_4.5rem_1rem]",
        )}
      >
        <button
          type="button"
          aria-expanded={open}
          aria-controls={detailId}
          onClick={() => setOpen((value) => !value)}
          // The whole row is the target; the device link sits above it.
          className="min-w-0 truncate text-left font-medium outline-none after:absolute after:inset-0 focus-visible:after:ring-2 focus-visible:after:ring-ring/50 focus-visible:after:ring-inset"
        >
          {formatAuditAction(row.action)}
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
        <span
          className={cn(FACT, "text-muted-foreground", !who && "max-md:hidden")}
          title={who || undefined}
        >
          {who}
        </span>
        {showDevice && (
          <span className={cn(FACT, "text-muted-foreground", !row.agent_id && "max-md:hidden")}>
            <DeviceName row={row} name={deviceName} href={deviceHref} />
          </span>
        )}
        <time
          dateTime={row.ts}
          title={fmtDateTime(row.ts)}
          className="text-right text-muted-foreground tabular-nums"
        >
          {fmtClock(row.ts)}
        </time>
        <ChevronDown
          aria-hidden
          className={cn(
            "size-4 text-muted-foreground transition-transform motion-reduce:transition-none",
            open && "rotate-180",
          )}
        />
      </div>
      {open && <AuditEntryDetails id={detailId} row={row} />}
    </li>
  );
}

function DeviceName({
  row,
  name,
  href,
}: {
  row: AuditRow;
  name: string | null;
  href: string | null;
}) {
  if (!row.agent_id) return null;
  const label = name ?? "Unknown device";
  if (!name || !href) return <>{label}</>;
  return (
    <Link
      to={href}
      className="relative z-10 rounded-sm underline-offset-4 outline-none hover:text-foreground hover:underline focus-visible:ring-2 focus-visible:ring-ring/50"
    >
      {label}
    </Link>
  );
}

function AuditEntryDetails({ id, row }: { id: string; row: AuditRow }) {
  const { pairs } = formatAuditDetail(row.action, row.detail);
  const facts = [
    { label: "When", value: fmtDateTime(row.ts) },
    ...(row.client_ip ? [{ label: "From", value: row.client_ip }] : []),
    ...pairs,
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
          <dd className="max-h-56 min-w-0 overflow-auto break-words whitespace-pre-wrap [overflow-wrap:anywhere]">
            {fact.value}
          </dd>
        </div>
      ))}
    </dl>
  );
}
