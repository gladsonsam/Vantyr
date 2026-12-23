import { isApiError } from "@/api";
import { useRefreshDnsList } from "@/api/queries/dnsManagement";
import type {
  DnsBlockingList,
  DnsDownloadState,
  DnsGatewayStatus,
  DnsSourceStatus,
} from "@/api/types";
import { notify } from "@/app/providers/notifications";
import { fmtClock, fmtDayLabel, parseTimestamp } from "@/lib/utils";

/** Worst first: with several gateways, the one that needs attention is the one worth showing. */
const SEVERITY: DnsDownloadState[] = [
  "unavailable",
  "quarantined",
  "failed_with_last_good",
  "stale",
  "never_fetched",
  "fresh",
  "disabled",
];

/** Only states someone may have to act on; a list that works just shows its numbers. */
const PROBLEM: Partial<Record<DnsDownloadState, { state: string; text: string }>> = {
  unavailable: { state: "Couldn’t download", text: "text-destructive" },
  quarantined: { state: "Couldn’t be read", text: "text-destructive" },
  failed_with_last_good: { state: "Update failed", text: "text-warning" },
  stale: { state: "Out of date", text: "text-warning" },
};

/** A new list has nothing to download until the gateway has picked the settings up. */
const NOT_YET_APPLIED = /desired config is not applied/i;

/** What went wrong in plain words. The gateway's own error text is never shown. */
function cause({ download, last_error: error }: DnsSourceStatus): string {
  if (error && /cooldown/i.test(error)) return "Tried too often. It will try again later.";
  if (error && /exceed|limit|too (big|large|many)/i.test(error)) return "This list is too big.";
  if (download === "quarantined" || (error && /validation|cache/i.test(error)))
    return "This list couldn’t be read.";
  if (error && /HTTP (401|403|404|410)\b/.test(error))
    return "The website no longer offers this list.";
  return download === "stale" && !error ? "Hasn’t updated for a while." : "Couldn’t download.";
}

/** "14:50" today, "yesterday", or "20 Dec". */
function copyDate(iso: string, now: Date): string | null {
  const date = parseTimestamp(iso);
  if (!date) return null;
  const day = fmtDayLabel(date, now);
  if (day === "Today") return fmtClock(iso);
  if (day === "Yesterday") return "yesterday";
  return date.toLocaleDateString([], {
    day: "numeric",
    month: "short",
    ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
}

/** What someone should know about a list that is not up to date, or `null` when it is fine. */
export function listProblem(report: DnsSourceStatus | undefined, now = new Date()) {
  const problem = report && PROBLEM[report.download];
  if (!problem || NOT_YET_APPLIED.test(report.last_error ?? "")) return null;
  const copy = report.fetched_at && listInUse(report) ? copyDate(report.fetched_at, now) : null;
  const outcome = copy
    ? `Still using the copy from ${copy}.`
    : listInUse(report)
      ? "Still using the last copy."
      : "It isn’t blocking anything.";
  return { ...problem, detail: `${cause(report)} ${outcome}` };
}

/** A list blocks something once a gateway holds a copy with rules in it. */
export function listInUse(report: DnsSourceStatus | undefined): boolean {
  return (
    !!report &&
    ["fresh", "stale", "failed_with_last_good"].includes(report.download) &&
    (report.rule_count ?? 0) > 0
  );
}

export function listReport(
  gateways: DnsGatewayStatus[] | undefined,
  id: string,
): DnsSourceStatus | undefined {
  return (gateways ?? [])
    .flatMap((gateway) => gateway.status?.sources.filter((source) => source.id === id) ?? [])
    .sort((a, b) => SEVERITY.indexOf(a.download) - SEVERITY.indexOf(b.download))[0];
}

export function categoryName(list: DnsBlockingList): string {
  return list.category === "mixed" ? "Ads & tracking" : list.title;
}

/** Asks the gateways to download one list now, and says how that went. */
export function useListRefresh(householdId: string) {
  const refresh = useRefreshDnsList(householdId);
  return {
    pendingId: refresh.isPending ? refresh.variables : null,
    refresh: (id: string, title: string) =>
      refresh.mutate(id, {
        onSuccess: (result) =>
          notify.info(result.created ? `Updating ${title}` : `${title} is already updating`),
        onError: (e) => {
          const wait =
            isApiError(e) && e.status === 429 && e.retryAfterSecs != null
              ? ` Try again in ${e.retryAfterSecs} seconds.`
              : "";
          notify.error(
            `Couldn’t update ${title}`,
            `${e instanceof Error ? e.message : "Request failed"}${wait}`,
          );
        },
      }),
  };
}
