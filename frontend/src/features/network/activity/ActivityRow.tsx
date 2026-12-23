import { useId, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { ChevronDown } from "lucide-react";
import { CUSTOM_DOMAINS_ID } from "@/features/network/dns/dnsQuickRules";
import type { NetworkEvent } from "@/features/network/runtime/types";
import { cn, fmtClock, fmtDateTimePrecise, parseTimestamp } from "@/lib/utils";
import {
  decisionLabel,
  dnsReasonText,
  eventDecision,
  rcodeLabel,
  RESPONSE_ERROR_LABEL,
  RESPONSE_OUTCOME_LABEL,
} from "./evidenceLib";
import { FactsRow } from "./FactsRow";
import type { EventGroup } from "./groupEvents";

export const CELL = "px-3 py-2.5 first:pl-5 last:pr-5 max-sm:px-4";
/** The reason needs room; on narrower screens it is in the row's details. */
export const WIDE_ONLY = "max-lg:hidden";

/** One lookup, or the same one repeated, on one line. Expanding it shows the technical facts. */
export function ActivityRow({
  group,
  open,
  onToggle,
  names,
  columns,
  action,
  showDevice,
}: {
  group: EventGroup;
  open: boolean;
  onToggle: () => void;
  /** List and app names by id. */
  names: Map<string, string>;
  columns: number;
  showDevice: boolean;
  /** What can be done about this lookup; undefined leaves the column out. */
  action?: ReactNode;
}) {
  const detailId = useId();
  const [event] = group.events;
  const times = group.events.length;
  const decision = eventDecision(event);
  const blocked = decision === "deny";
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
          className={cn(CELL, "whitespace-nowrap text-muted-foreground tabular-nums max-sm:hidden")}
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
            onClick={onToggle}
          >
            <span className="min-w-0 truncate" title={event.subject}>
              {event.subject || "Name not recorded"}
            </span>
            {times > 1 ? (
              <span
                className="shrink-0 text-xs font-normal text-muted-foreground tabular-nums"
                title={`${times} lookups`}
              >
                {times}×
              </span>
            ) : null}
            <ChevronDown
              aria-hidden
              className={cn("size-3.5 shrink-0 text-muted-foreground", open && "rotate-180")}
            />
          </button>
          <span className="mt-0.5 flex gap-3 text-xs text-muted-foreground sm:hidden">
            <span className="tabular-nums">{fmtClock(event.at)}</span>
            {result}
            {showDevice ? <DeviceName event={event} /> : null}
          </span>
        </td>
        {showDevice ? (
          <td className={cn(CELL, "max-sm:hidden")}>
            <DeviceName event={event} />
          </td>
        ) : null}
        <td className={cn(CELL, "max-sm:hidden")}>{result}</td>
        <td className={cn(CELL, "truncate text-muted-foreground", WIDE_ONLY)} title={reason}>
          {reason}
        </td>
        {action !== undefined ? (
          <td className={cn(CELL, "py-1.5 text-right whitespace-nowrap max-sm:hidden")}>
            {action}
          </td>
        ) : null}
      </tr>
      {open ? (
        <FactsRow id={detailId} span={columns} facts={sharedFacts(group, names)}>
          {times > 1 ? <Repeats events={group.events} /> : null}
          {action !== undefined ? (
            <div className="mt-4 empty:hidden sm:hidden">{action}</div>
          ) : null}
        </FactsRow>
      ) : null}
    </>
  );
}

/** The device by name, opening its page; without a name, the best that is known. */
function DeviceName({ event }: { event: NetworkEvent }) {
  const name = clientName(event);
  if (!event.deviceId)
    return (
      <span className="block min-w-0 truncate" title={name}>
        {name}
      </span>
    );
  return (
    <Link
      to={`/devices/${encodeURIComponent(event.deviceId)}`}
      title={name}
      className="block min-w-0 truncate rounded-sm underline-offset-4 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring"
    >
      {name}
    </Link>
  );
}

function clientName(event: NetworkEvent): string {
  return (
    (event.deviceId ? event.deviceLabel : null) ||
    event.dns?.clientHostname ||
    (event.dns?.clientAddress ?? event.clientAddress) ||
    "Unknown device"
  );
}

/** Every lookup behind one line: when, what kind, and how it was answered. */
function Repeats({ events }: { events: NetworkEvent[] }) {
  return (
    <ul
      aria-label="Each lookup"
      className="mt-4 max-h-64 overflow-y-auto border-t border-border/50 pt-3 tabular-nums"
    >
      {events.map((event) => (
        <li key={event.id} className="flex gap-6 py-0.5">
          <span title={fmtDateTimePrecise(event.at)}>{clockWithSeconds(event.at)}</span>
          <span className="w-14 text-muted-foreground">{event.dns?.queryType}</span>
          <span className="min-w-0 truncate text-muted-foreground">
            {event.dns?.responseOutcome ? RESPONSE_OUTCOME_LABEL[event.dns.responseOutcome] : null}
          </span>
        </li>
      ))}
    </ul>
  );
}

function clockWithSeconds(at: string): string {
  return parseTimestamp(at)?.toLocaleTimeString() ?? "Unknown time";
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
    ["Name on the network", dns?.clientHostname],
    ["Reply", dns?.responseOutcome && RESPONSE_OUTCOME_LABEL[dns.responseOutcome]],
    ["Reply code", dns?.responseRcode ? rcodeLabel(dns.responseRcode) : null],
    ["Reply error", dns?.responseError && RESPONSE_ERROR_LABEL[dns.responseError]],
    ["Time", fmtDateTimePrecise(event.at)],
  ];
  return facts.filter((fact): fact is [string, string] => Boolean(fact[1]));
}

/** The facts every lookup on the line has in common; what differs is listed for each of them. */
function sharedFacts({ events }: EventGroup, names: Map<string, string>): [string, string][] {
  const [first, ...rest] = events.map((event) => lookupFacts(event, names));
  const others = rest.map((facts) => new Map(facts));
  return (first ?? []).filter(([label, value]) =>
    others.every((facts) => facts.get(label) === value),
  );
}
