import { isApiError } from "@/api";
import { useRefreshDnsList } from "@/api/queries/dnsManagement";
import type {
  DnsBlockingList,
  DnsDownloadState,
  DnsGatewayStatus,
  DnsSourceStatus,
} from "@/api/types";
import { notify } from "@/app/providers/notifications";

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
  quarantined: { state: "Rejected", text: "text-destructive" },
  failed_with_last_good: { state: "Update failed", text: "text-warning" },
  stale: { state: "Out of date", text: "text-warning" },
};

export function listProblem(report: DnsSourceStatus | undefined) {
  const problem = report && PROBLEM[report.download];
  if (!problem) return null;
  return {
    ...problem,
    detail: report.last_error ? `${problem.state}: ${report.last_error}` : problem.state,
  };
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
