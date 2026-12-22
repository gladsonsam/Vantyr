import { Fragment, useId, useState, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import type { NetworkEvent } from "@/features/network/runtime/types";
import { cn, fmtDateTimePrecise } from "@/lib/utils";
import {
  decisionLabel,
  dnsReasonText,
  eventDecision,
  rcodeLabel,
  RESPONSE_OUTCOME_LABEL,
} from "./evidenceLib";

/** Compact query row; response facts remain separate from the policy decision. */
export function ActivityRow({
  event,
  action,
  showDevice = true,
}: {
  event: NetworkEvent;
  showDevice?: boolean;
  /** What can be done about this query. Pass null (not undefined) to keep the column. */
  action?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const detailId = useId();
  const {
    decision,
    dns,
    address,
    client,
    time,
    reason,
    category,
    currentCategory,
    currentCategoryLabel,
    response,
  } = activityPresentation(event);

  return (
    <Fragment>
      <tr className="border-b border-border/60 transition-colors hover:bg-muted/35">
        <td
          className="px-3 py-2.5 align-middle text-xs whitespace-nowrap text-muted-foreground tabular-nums"
          title={fmtDateTimePrecise(event.at)}
        >
          {time}
        </td>
        <td className="max-w-64 px-3 py-2.5 align-middle max-sm:w-full max-sm:max-w-0 sm:min-w-36">
          <button
            type="button"
            className="flex w-full items-center gap-2 rounded-sm text-left text-sm font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring"
            aria-expanded={open}
            aria-controls={detailId}
            onClick={() => setOpen(!open)}
          >
            <span className="min-w-0 truncate" title={event.subject}>
              {event.subject || "Not recorded"}
            </span>
            <ChevronDown
              aria-hidden
              className={cn(
                "size-3.5 shrink-0 text-muted-foreground transition-transform",
                open && "rotate-180",
              )}
            />
          </button>
          <span className="block truncate text-xs text-muted-foreground sm:hidden">
            <span className={decision === "deny" ? "text-destructive" : undefined}>
              {decisionLabel(decision)}
            </span>
            {showDevice ? <span className="ml-2">{client}</span> : null}
          </span>
          {currentCategoryLabel ? (
            <span
              className="text-xs capitalize text-muted-foreground"
              title="Current website category"
            >
              {currentCategoryLabel}
            </span>
          ) : null}
        </td>
        {showDevice ? (
          <td className="min-w-28 max-w-48 max-sm:hidden px-3 py-2.5 align-middle">
            <div className="truncate text-sm" title={address ?? client}>
              {client}
            </div>
          </td>
        ) : null}
        <DecisionCell decision={decision} reason={reason} />
        {action !== undefined ? (
          <td className="px-3 py-1.5 text-right align-middle whitespace-nowrap">{action}</td>
        ) : null}
      </tr>
      {open ? (
        <ActivityDetailsRow
          detailId={detailId}
          columns={3 + (showDevice ? 1 : 0) + (action !== undefined ? 1 : 0)}
          dns={dns}
          address={address}
          client={client}
          event={event}
          response={response}
          category={category}
          currentCategory={currentCategory}
        />
      ) : null}
    </Fragment>
  );
}

function DecisionCell({
  decision,
  reason,
}: {
  decision: ReturnType<typeof eventDecision>;
  reason: string;
}) {
  const blocked = decision === "deny";
  return (
    <td className="max-w-48 px-3 py-2.5 align-middle max-sm:hidden sm:min-w-28">
      <span
        className={cn(
          "text-sm",
          blocked ? "font-medium text-destructive" : "text-muted-foreground",
        )}
      >
        {decisionLabel(decision)}
      </span>
      {blocked && reason ? (
        <div className="truncate text-xs text-muted-foreground" title={reason}>
          {reason}
        </div>
      ) : null}
    </td>
  );
}

function ActivityDetailsRow({
  detailId,
  columns,
  dns,
  address,
  client,
  event,
  response,
  category,
  currentCategory,
}: {
  detailId: string;
  columns: number;
  dns: import("@/features/network/runtime/types").DnsEventDetail | undefined;
  address: string | undefined;
  client: string;
  event: NetworkEvent;
  response: string;
  category: string | undefined;
  currentCategory: { key: string; classifierId: string; revision: number } | undefined;
}) {
  return (
    <tr id={detailId} className="border-b border-border bg-muted/20">
      <td colSpan={columns} className="px-5 py-4">
        <dl className="grid gap-x-8 gap-y-4 text-xs sm:grid-cols-2 xl:grid-cols-4">
          {[
            ["Query type", dns?.queryType || "Not recorded"],
            ["Protocol", dns?.protocol.toUpperCase() ?? "Not recorded"],
            ...(address && client !== address ? [["Client address", address]] : []),
            ["Policy reason", dnsReasonText(event.reason).replace(/_/g, " ")],
            ["DNS response code", response],
            ...(dns?.responseOutcome
              ? [["Reply", RESPONSE_OUTCOME_LABEL[dns.responseOutcome]]]
              : []),
            ...(dns?.responseError ? [["Response error", dns.responseError]] : []),
            ...(dns?.appliedRule ? [["Matched rule", dns.appliedRule]] : []),
            ...(dns?.filterSourceId
              ? [["Filter list", dns.blockListTitle ?? dns.filterSourceId]]
              : []),
            ...(category ? [["List purpose", category]] : []),
            ...(currentCategory
              ? [
                  ["Category source", currentCategory.classifierId],
                  ["Catalog revision", String(currentCategory.revision)],
                ]
              : []),
            ...(event.revision !== null ? [["Policy revision", String(event.revision)]] : []),
            ["Recorded at", fmtDateTimePrecise(event.at)],
            ...(dns?.receivedAt ? [["Received", fmtDateTimePrecise(dns.receivedAt)]] : []),
          ].map(([label, value]) => (
            <div key={label}>
              <dt className="mb-1 text-muted-foreground">{label}</dt>
              <dd className="break-words">{value}</dd>
            </div>
          ))}
        </dl>
      </td>
    </tr>
  );
}

function activityPresentation(event: NetworkEvent) {
  const decision = eventDecision(event);
  const dns = event.dns;
  const address = dns?.clientAddress ?? event.clientAddress;
  const hostname = dns?.clientHostname;
  const client =
    hostname || (event.deviceId ? event.deviceLabel : null) || address || "Unknown client";
  const date = new Date(event.at);
  const time = Number.isNaN(date.getTime())
    ? "Not recorded"
    : date.toLocaleTimeString([], { hour12: false });
  const customDomain =
    dns?.filterBlocked &&
    dns.filterSourceKind === "service" &&
    dns.filterSourceId === "custom-domains";
  const reason = customDomain
    ? "Custom blocked domain"
    : (dns?.blockListTitle ??
      (dns?.filterBlocked
        ? `Block list: ${dns.filterSourceId ?? "unknown"}`
        : dnsReasonText(event.reason).replace(/_/g, " ")));
  const category = customDomain
    ? "Custom rule"
    : dns?.blockCategory
      ? (
          {
            mixed: "Mixed list",
            adult: "Adult content",
            gambling: "Gambling",
            security: "Security",
          } as Record<string, string>
        )[dns.blockCategory]
      : undefined;
  const currentCategory = dns?.currentCategory;
  const currentCategoryLabel = currentCategory?.key.replace(/[_-]+/g, " ");
  const response = dns?.responseRcode !== undefined ? rcodeLabel(dns.responseRcode) : "—";
  return {
    decision,
    dns,
    address,
    client,
    time,
    reason,
    category,
    currentCategory,
    currentCategoryLabel,
    response,
  };
}
