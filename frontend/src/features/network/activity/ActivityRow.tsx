import { useId, useState, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { CUSTOM_DOMAINS_ID } from "@/features/network/dns/dnsQuickRules";
import type { NetworkEvent } from "@/features/network/runtime/types";
import { cn, fmtClock, fmtDateTimePrecise } from "@/lib/utils";
import {
  decisionLabel,
  dnsReasonText,
  eventDecision,
  rcodeLabel,
  RESPONSE_ERROR_LABEL,
  RESPONSE_OUTCOME_LABEL,
} from "./evidenceLib";
import { FactsRow } from "./FactsRow";

export const CELL = "px-3 py-2.5 first:pl-5 last:pr-5";
/** The reason needs room; on narrower screens it is in the row's details. */
export const WIDE_ONLY = "max-lg:hidden";

/** One lookup on one line. Expanding it shows the technical facts. */
export function ActivityRow({
  event,
  names,
  columns,
  action,
  showDevice,
}: {
  event: NetworkEvent;
  /** List and app names by id. */
  names: Map<string, string>;
  columns: number;
  showDevice: boolean;
  /** What can be done about this lookup; undefined leaves the column out. */
  action?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const detailId = useId();
  const decision = eventDecision(event);
  const blocked = decision === "deny";
  const client = clientName(event);
  const reason = blocked ? blockedBy(event, names) : "";
  const result = (
    <span className={blocked ? "font-medium text-destructive" : "text-muted-foreground"}>
      {decisionLabel(decision)}
    </span>
  );

  return (
    <>
      <tr className="group transition-colors duration-100 hover:bg-muted/35">
        <td
          className={cn(CELL, "whitespace-nowrap text-muted-foreground tabular-nums")}
          title={fmtDateTimePrecise(event.at)}
        >
          {fmtClock(event.at)}
        </td>
        <td className={CELL}>
          <button
            type="button"
            className="flex w-full items-center gap-2 rounded-sm text-left font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring"
            aria-expanded={open}
            aria-controls={open ? detailId : undefined}
            onClick={() => setOpen(!open)}
          >
            <span className="min-w-0 truncate" title={event.subject}>
              {event.subject || "Name not recorded"}
            </span>
            <ChevronDown
              aria-hidden
              className={cn("size-3.5 shrink-0 text-muted-foreground", open && "rotate-180")}
            />
          </button>
          <span className="mt-0.5 flex gap-2 text-xs text-muted-foreground sm:hidden">
            {result}
            {showDevice ? <span className="min-w-0 truncate">{client}</span> : null}
          </span>
        </td>
        {showDevice ? (
          <td className={cn(CELL, "truncate max-sm:hidden")} title={client}>
            {client}
          </td>
        ) : null}
        <td className={cn(CELL, "max-sm:hidden")}>{result}</td>
        <td className={cn(CELL, "truncate text-muted-foreground", WIDE_ONLY)} title={reason}>
          {reason}
        </td>
        {action !== undefined ? (
          <td className={cn(CELL, "py-1.5 text-right whitespace-nowrap")}>{action}</td>
        ) : null}
      </tr>
      {open ? <FactsRow id={detailId} span={columns} facts={lookupFacts(event, names)} /> : null}
    </>
  );
}

function clientName(event: NetworkEvent): string {
  return (
    event.dns?.clientHostname ||
    (event.deviceId ? event.deviceLabel : null) ||
    (event.dns?.clientAddress ?? event.clientAddress) ||
    "Unknown device"
  );
}

/** "rate_limited" reads as "Rate limited". */
function plainWords(code: string): string {
  const words = code.replace(/[_-]+/g, " ").trim();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

function sourceName(event: NetworkEvent, names: Map<string, string>): string | null {
  const id = event.dns?.filterSourceId;
  if (event.dns?.blockListTitle) return event.dns.blockListTitle;
  return id ? (names.get(id) ?? plainWords(id)) : null;
}

/** What stopped the lookup: your own rule, a list or an app, or else the gateway's reason. */
function blockedBy(event: NetworkEvent, names: Map<string, string>): string {
  const { dns } = event;
  if (dns?.filterBlocked && dns.filterSourceId === CUSTOM_DOMAINS_ID) return "Blocked by you";
  return (
    (dns?.filterBlocked && sourceName(event, names)) || plainWords(dnsReasonText(event.reason))
  );
}

const LIST_PURPOSE: Record<string, string> = {
  mixed: "Several",
  adult: "Adult content",
  gambling: "Gambling",
  security: "Security",
};

/** Only what was recorded; a missing fact is left out rather than listed as missing. */
function lookupFacts(event: NetworkEvent, names: Map<string, string>): [string, string][] {
  const { dns } = event;
  const facts: [string, string | null | undefined][] = [
    ["Website category", dns?.currentCategory && plainWords(dns.currentCategory.key)],
    ["Reason", plainWords(dnsReasonText(event.reason))],
    ["Block list or app", sourceName(event, names)],
    ["List blocks", dns?.blockCategory && LIST_PURPOSE[dns.blockCategory]],
    ["Matched rule", dns?.appliedRule],
    ["Record type", dns?.queryType],
    ["Protocol", dns?.protocol.toUpperCase()],
    ["Device address", dns?.clientAddress ?? event.clientAddress],
    ["Reply", dns?.responseOutcome && RESPONSE_OUTCOME_LABEL[dns.responseOutcome]],
    ["Reply code", dns?.responseRcode ? rcodeLabel(dns.responseRcode) : null],
    ["Reply error", dns?.responseError && RESPONSE_ERROR_LABEL[dns.responseError]],
    ["Time", fmtDateTimePrecise(event.at)],
  ];
  return facts.filter((fact): fact is [string, string] => Boolean(fact[1]));
}
