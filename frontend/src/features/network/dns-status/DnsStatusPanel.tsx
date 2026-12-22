import type { ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Server } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { useDnsManagement, useDnsReporters, useDnsStatus } from "@/api/queries/dnsManagement";
import { networkQueries } from "@/api/queries/network";
import type { DnsDeliveryView, DnsGatewayStatus, DnsReporter, DnsSourceStatus } from "@/api/types";
import { EmptyState } from "@/components/common/EmptyState";
import { SectionCard } from "@/components/common/SectionCard";
import { PageLoading } from "@/features/network/components/PageLoading";
import { QueryError } from "@/features/network/components/QueryError";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { MoreRows } from "@/features/network/dns/SettingRow";
import { listProblem } from "@/features/network/dns/listStatus";
import { cn } from "@/lib/utils";
import { GATEWAY_STATE, gatewayState } from "./gatewayState";

/**
 * One card per DNS gateway: is it up to date, when was it last heard from, and how its block lists are
 * doing. Works with `network_events` alone; `canManage` adds names and delivery, which only
 * administrators may read.
 */
export function DnsStatusPanel({
  householdId,
  canManage,
}: {
  householdId: string;
  canManage?: boolean;
}) {
  const status = useDnsStatus(householdId);
  const reporters = useDnsReporters(householdId);
  const management = useDnsManagement(householdId, { enabled: !!canManage });
  const inventory = useQuery({ ...networkQueries.gateways(householdId), enabled: !!canManage });

  if (status.isPending) return <PageLoading />;
  if (status.isError)
    return (
      <QueryError
        title="DNS status"
        error={status.error}
        scope="network_events"
        onRetry={() => void status.refetch()}
      />
    );

  const view = status.data;
  const names = new Map((inventory.data?.gateways ?? []).map((g) => [g.id, g.label]));
  const delivery = management.data?.delivery ?? [];
  const reports = reporters.data?.reporters ?? [];
  const titles = new Map(
    (management.data?.desired?.config.sources ?? []).map((s) => [s.id, s.metadata.title]),
  );
  const gateways = allGateways(view.gateways, delivery, reports);

  if (gateways.length === 0) {
    if (reporters.isPending) return <PageLoading />;
    return (
      <EmptyState
        title="No DNS gateway has reported yet"
        icon={<Server className="size-5" />}
        iconVariant="icon"
        action={
          canManage ? (
            <Button nativeButton={false} render={<Link to="/network/gateways" />}>
              View gateways
            </Button>
          ) : undefined
        }
      />
    );
  }
  return (
    <div className="space-y-6">
      {gateways.map((gateway) => (
        <GatewayCard
          key={gateway.gateway_id}
          gateway={gateway}
          name={names.get(gateway.gateway_id)}
          saved={view.desired_version}
          now={status.dataUpdatedAt}
          delivery={delivery.find((d) => d.gateway_id === gateway.gateway_id)}
          reporter={reports.find((r) => r.gateway_id === gateway.gateway_id)}
          titles={titles}
        />
      ))}
    </div>
  );
}

/**
 * A gateway can fetch its settings, or report lookups, before (or without ever) sending a status, so
 * it is listed as soon as anything has been heard from it.
 */
function allGateways(
  reported: DnsGatewayStatus[],
  delivery: DnsDeliveryView[],
  reporters: DnsReporter[],
): DnsGatewayStatus[] {
  const known = new Map(reported.map((gateway) => [gateway.gateway_id, gateway]));
  for (const { gateway_id, delivered_version, reported_version } of delivery)
    if (!known.has(gateway_id))
      known.set(gateway_id, { gateway_id, delivered_version, reported_version, status: null });
  for (const { gateway_id } of reporters)
    if (!known.has(gateway_id)) known.set(gateway_id, { gateway_id, status: null });
  return [...known.values()];
}

/** The newer of the two ways a gateway is heard from. */
function lastSeen(gateway: DnsGatewayStatus, reporter: DnsReporter | undefined) {
  return [gateway.status?.received_at, reporter?.last_reporter_report_at]
    .filter((at): at is string => !!at)
    .sort((a, b) => Date.parse(b) - Date.parse(a))[0];
}

function lostQueries(reporter: DnsReporter | undefined): number {
  if (!reporter) return 0;
  const { rejected, dropped_retry, lost_queue, invalid } = reporter.counters;
  return rejected + dropped_retry + lost_queue + invalid;
}

function GatewayCard({
  gateway,
  name,
  saved,
  now,
  delivery,
  reporter,
  titles,
}: {
  gateway: DnsGatewayStatus;
  name: string | undefined;
  saved: number | null;
  now: number;
  delivery: DnsDeliveryView | undefined;
  reporter: DnsReporter | undefined;
  titles: Map<string, string>;
}) {
  const { status } = gateway;
  const state = GATEWAY_STATE[gatewayState(gateway, saved, now, reporter)];
  const seen = lastSeen(gateway, reporter);
  const lost = lostQueries(reporter);
  const error = status?.applied?.last_error;
  return (
    <SectionCard
      rows
      title={name ?? "DNS gateway"}
      action={
        <span className="flex items-baseline gap-4 text-sm">
          <span className={cn("font-medium", state.text)}>{state.label}</span>
          {seen ? (
            <span className="text-muted-foreground max-sm:hidden">
              Last seen <TimeAgo iso={seen} />
            </span>
          ) : null}
        </span>
      }
    >
      {error ? <p className="px-5 py-3 text-sm break-words text-destructive">{error}</p> : null}
      {lost > 0 ? (
        <p className="px-5 py-3 text-sm text-warning">
          {reporter?.counters_saturated ? "At least " : ""}
          {lost.toLocaleString()} {lost === 1 ? "lookup is" : "lookups are"} missing from the query
          log
        </p>
      ) : null}
      {status?.sources.length ? <ListTable sources={status.sources} titles={titles} /> : null}
      <MoreRows title="Details">
        <dl className="grid gap-x-8 gap-y-3 px-5 py-4 text-sm sm:grid-cols-2">
          <Detail label="Saved settings">{saved === null ? "None" : `Version ${saved}`}</Detail>
          <Detail label="In use">
            {status?.applied ? `Version ${status.applied.config_version}` : "Unknown"}
          </Detail>
          {status?.applied?.applied_at ? (
            <Detail label="Applied">
              <TimeAgo iso={status.applied.applied_at} />
            </Detail>
          ) : null}
          {delivery?.delivered_at ? (
            <Detail label="Settings fetched">
              <TimeAgo iso={delivery.delivered_at} />
            </Detail>
          ) : null}
          <Detail label="Gateway ID">{gateway.gateway_id}</Detail>
          {status?.applied ? (
            <Detail label="Settings hash">{status.applied.body_sha256}</Detail>
          ) : null}
        </dl>
      </MoreRows>
    </SectionCard>
  );
}

function Detail({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="min-w-0">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="break-words tabular-nums">{children}</dd>
    </div>
  );
}

const CELL = "px-3 py-2.5 first:pl-5 last:pr-5";

/** Lists that are switched off are left out; a failing one says why under its name. */
function ListTable({
  sources,
  titles,
}: {
  sources: DnsSourceStatus[];
  titles: Map<string, string>;
}) {
  const shown = sources.filter((source) => source.download !== "disabled");
  if (shown.length === 0) return null;
  return (
    <table className="w-full table-fixed text-left text-sm">
      <thead className="border-b border-border/50 text-xs text-muted-foreground">
        <tr>
          <th scope="col" className={cn(CELL, "font-medium")}>
            Block list
          </th>
          <th scope="col" className={cn(CELL, "w-24 text-right font-medium max-sm:hidden")}>
            Rules
          </th>
          <th scope="col" className={cn(CELL, "w-28 text-right font-medium")}>
            Updated
          </th>
          <th scope="col" className={cn(CELL, "w-36 text-right font-medium")}>
            State
          </th>
        </tr>
      </thead>
      <tbody className="divide-y divide-border/50">
        {shown.map((source) => (
          <ListTableRow
            key={source.id}
            source={source}
            title={titles.get(source.id) ?? source.id.replace(/[-_]+/g, " ")}
          />
        ))}
      </tbody>
    </table>
  );
}

function ListTableRow({ source, title }: { source: DnsSourceStatus; title: string }) {
  const problem = listProblem(source);
  return (
    <tr>
      <td className={CELL}>
        <div className="truncate font-medium" title={title}>
          {title}
        </div>
        {source.last_error && problem ? (
          <div className="truncate text-xs text-muted-foreground" title={source.last_error}>
            {source.last_error}
          </div>
        ) : null}
      </td>
      <td className={cn(CELL, "text-right text-muted-foreground tabular-nums max-sm:hidden")}>
        {source.rule_count?.toLocaleString()}
      </td>
      <td className={cn(CELL, "text-right text-muted-foreground")}>
        {source.fetched_at ? <TimeAgo iso={source.fetched_at} /> : null}
      </td>
      <td className={cn(CELL, "text-right", listTone(source, problem?.text))}>
        {problem?.state ?? (source.download === "fresh" ? "Up to date" : "Not yet")}
      </td>
    </tr>
  );
}

function listTone(source: DnsSourceStatus, problem: string | undefined): string {
  if (problem) return problem;
  return source.download === "fresh" ? "text-success" : "text-muted-foreground";
}
