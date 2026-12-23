import { useMemo, useState } from "react";
import { useQueries } from "@tanstack/react-query";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { isApiError } from "@/api";
import { networkQueries, useAudit } from "@/api/queries/network";
import type { NetworkAuditFilters, NetworkAuditRow } from "@/api/types";
import { RetryButton } from "@/components/common/ActionNotice";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { PageLoading } from "@/features/network/components/PageLoading";
import { QueryError } from "@/features/network/components/QueryError";
import { useHouseholdNames } from "@/features/network/components/useHouseholdNames";
import { useDebouncedCommit } from "@/features/network/lib/useDebouncedCommit";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { cn } from "@/lib/utils";
import { AuditFilters, type AuditInputs } from "./AuditFilters";
import { AuditRow } from "./AuditRow";

const MAX_TEXT = 128;
// eslint-disable-next-line no-control-regex
const CONTROL_CHARS = /[\u0000-\u001f\u007f]/;
const NO_INPUT: AuditInputs = { action: "", actor: "", from: "", to: "", pageSize: "50" };

/** A username the server would accept, or why not. */
function actorProblem(value: string): string | null {
  if (value.length > MAX_TEXT) return `At most ${MAX_TEXT} characters.`;
  if (CONTROL_CHARS.test(value)) return "That isn’t a username.";
  return null;
}

/** `datetime-local` value (browser local time) to an RFC3339 UTC instant; null when empty/invalid. */
function toInstant(value: string, endOfMinute: boolean): string | null {
  if (!value) return null;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  if (endOfMinute) date.setSeconds(59, 999);
  return date.toISOString();
}

function useAuditInputs() {
  const [inputs, setInputs] = useState(NO_INPUT);
  // Typing is sent once it settles; everything else applies at once.
  const [actor, setActor] = useState("");
  const commitActor = useDebouncedCommit<string>(setActor);
  const from = toInstant(inputs.from, false);
  const to = toInstant(inputs.to, true);
  const range = from && to && from > to ? "“From” must be before “To”." : null;
  const problems = { actor: actorProblem(inputs.actor.trim()), range };
  const filters = useMemo<NetworkAuditFilters>(() => {
    const next: NetworkAuditFilters = { limit: Number(inputs.pageSize) };
    const who = actor.trim();
    if (inputs.action) next.action = inputs.action;
    if (who && !actorProblem(who)) next.actor = who;
    if (!range) {
      if (from) next.from = from;
      if (to) next.to = to;
    }
    return next;
  }, [inputs.pageSize, inputs.action, actor, from, to, range]);
  return {
    inputs,
    problems,
    filters,
    change: (patch: Partial<AuditInputs>) => {
      setInputs((current) => ({ ...current, ...patch }));
      if (patch.actor !== undefined) commitActor(patch.actor);
    },
    clear: () => {
      setInputs((current) => ({ ...NO_INPUT, pageSize: current.pageSize }));
      setActor("");
    },
  };
}

/** The first page plus every "Load more" page for the current filters, as one list. */
function useAuditPages(household: string, filters: NetworkAuditFilters) {
  const key = JSON.stringify(filters);
  // Later pages, keyed by the filters they were fetched for, so changing a filter resets the list.
  const [more, setMore] = useState<{ key: string; offsets: number[] }>({ key: "", offsets: [] });
  const offsets = more.key === key ? more.offsets : [];
  const first = useAudit(household, { ...filters, offset: 0 });
  const extra = useQueries({
    queries: offsets.map((offset) => networkQueries.audit(household, { ...filters, offset })),
  });
  const lastExtra = extra[extra.length - 1];
  const last = (lastExtra ?? first).data;
  const nextOffset = first.isPlaceholderData ? null : (last?.next_offset ?? null);
  return {
    first,
    lastExtra,
    rows: uniqueRows([first.data?.rows ?? [], ...extra.map((page) => page.data?.rows ?? [])]),
    /** More exist, but the server stops paging here. */
    limited: Boolean(last && nextOffset === null && last.pagination_limited),
    loadMore:
      nextOffset === null ? null : () => setMore({ key, offsets: [...offsets, nextOffset] }),
  };
}

function uniqueRows(lists: NetworkAuditRow[][]): NetworkAuditRow[] {
  const seen = new Set<number>();
  return lists.flat().filter((row) => {
    if (seen.has(row.id)) return false;
    seen.add(row.id);
    return true;
  });
}

function AuditRows({
  rows,
  names,
  stale,
}: {
  rows: NetworkAuditRow[];
  names: ReturnType<typeof useHouseholdNames>;
  /** Still the previous filters' rows. */
  stale: boolean;
}) {
  if (rows.length === 0) return null;
  return (
    <ul
      aria-label="Changes, newest first"
      aria-busy={stale}
      className={cn("divide-y divide-border/50", stale && "opacity-60")}
    >
      {rows.map((row) => (
        <AuditRow key={row.id} row={row} names={names} />
      ))}
    </ul>
  );
}

function OlderChanges({
  lastPage,
  limited,
  loadMore,
}: Pick<ReturnType<typeof useAuditPages>, "limited" | "loadMore"> & {
  lastPage: ReturnType<typeof useAuditPages>["lastExtra"] | undefined;
}) {
  return (
    <>
      {lastPage?.isError ? (
        <div role="alert" className="flex items-center gap-3 px-5 py-3 text-sm text-destructive">
          Couldn’t load more.
          <RetryButton onClick={() => void lastPage.refetch()} />
        </div>
      ) : null}
      {limited ? (
        <p className="px-5 py-3 text-sm text-muted-foreground">
          Pick an earlier date to see older changes.
        </p>
      ) : null}
      {loadMore ? (
        <div className="px-5 py-3 text-center">
          <Button variant="ghost" size="sm" disabled={lastPage?.isFetching} onClick={loadMore}>
            {lastPage?.isFetching ? <Spinner /> : null}
            Load more
          </Button>
        </div>
      ) : null}
    </>
  );
}

const unique = (values: string[]) => [...new Set(values)].sort();

/** Who changed what in this household, newest first. The server applies the filters. */
export function NetworkAuditPage() {
  const household = useNetworkHousehold();
  const names = useHouseholdNames(household.id);
  const { inputs, problems, filters, change, clear } = useAuditInputs();
  const { first, lastExtra, rows, limited, loadMore } = useAuditPages(household.id, filters);

  if (first.isPending) return <PageLoading />;
  const badRequest = isApiError(first.error) && first.error.status === 400;
  if (first.isError && !first.data && !badRequest) {
    return (
      <div className="space-y-6">
        <SettingsPageHeader title="Change history" />
        <QueryError
          title="Change history"
          error={first.error}
          scope="network_admin"
          onRetry={() => void first.refetch()}
        />
      </div>
    );
  }
  const filtered = [filters.action, filters.actor, filters.from, filters.to].some(Boolean);
  return (
    <div className="space-y-6">
      <SettingsPageHeader title="Change history" />
      <SectionCard rows label="Audit">
        <AuditFilters
          inputs={inputs}
          problems={problems}
          seenActions={unique(rows.map((row) => row.action))}
          seenActors={unique(rows.map((row) => row.actor))}
          onChange={change}
          onClear={clear}
        >
          <RefreshButton loading={first.isFetching} onClick={() => void first.refetch()} />
        </AuditFilters>
        {first.isError ? (
          <p role="alert" className="px-5 py-3 text-sm text-destructive">
            {badRequest ? first.error?.message : "Couldn’t refresh. This is the last list we have."}
          </p>
        ) : null}
        <AuditRows rows={rows} names={names} stale={first.isPlaceholderData} />
        {rows.length === 0 && !first.isError ? (
          <SectionEmpty>{filtered ? "Nothing matches" : "No changes yet"}</SectionEmpty>
        ) : null}
        <OlderChanges lastPage={lastExtra} limited={limited} loadMore={loadMore} />
      </SectionCard>
    </div>
  );
}
