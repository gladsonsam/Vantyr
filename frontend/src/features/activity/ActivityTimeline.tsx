import { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { ScreenshotDialog } from "@/components/common/ScreenshotDialog";
import { Spinner } from "@vantyr/ui/components/spinner";
import { formatDuration, type Session } from "./sessionAggregator";
import {
  filterTimelineSessions,
  findHighlightIndex,
  fmtTime,
  groupSessionsByDay,
  prepareTimelineSessions,
} from "./sessionTimeline";
import { resolveDateRangeToDayBounds, type ActivityDateValue } from "./activityDateRange";
import { ActivityFilterBar } from "./ActivityFilterBar";
import { SessionRow } from "./SessionRow";
import { AppMark } from "./AppMark";
import { DayStrip } from "./DayStrip";
import { foldTimeline, type TimelineItem } from "./activityBlocks";
import { QuickSwitches } from "./QuickSwitches";
import { computeDayStats } from "./dayStats";
import { SectionCard } from "@/components/common/SectionCard";
import { useActivityFilters, type ActivityFilters } from "./useActivityFilters";

const PAGE_SIZE = 120;

interface ActivityTimelineProps {
  /** When set, Activity filters can be synced to `?activity=` in the URL. */
  agentId?: string;
  sessions: Session[];
  loading?: boolean;
  onRefresh?: () => void;
  onLoadMore?: () => void;
  hasMoreOlder?: boolean;
  loadingMore?: boolean;
  /** ISO string timestamp — scroll to and highlight the nearest session */
  highlightTimestamp?: string | null;
}

export function ActivityTimeline({
  agentId,
  sessions,
  loading,
  onRefresh,
  onLoadMore,
  hasMoreOlder = false,
  loadingMore = false,
  highlightTimestamp,
}: ActivityTimelineProps) {
  const filters = useActivityFilters(agentId);
  const { searchQuery, alertsOnly, appFilterExe, jumpRangeValue, isFiltered } = filters;
  const [screenshotModalId, setScreenshotModalId] = useState<number | null>(null);
  /** Session picked from the overview strip; its row opens and scrolls into view. */
  const [focusedId, setFocusedId] = useState<string | null>(null);

  const loadMoreVantyrRef = useRef<HTMLDivElement | null>(null);
  const lastAutoLoadMoreAtMsRef = useRef<number>(0);

  const sorted = useMemo(() => prepareTimelineSessions(sessions), [sessions]);
  const jumpRangeBounds = useMemo(
    () => resolveDateRangeToDayBounds(jumpRangeValue),
    [jumpRangeValue],
  );
  /** Deferred so typing in search does not re-filter a huge list on every keystroke. */
  const deferredSearchQuery = useDeferredValue(searchQuery);
  const filteredSorted = useMemo(
    () =>
      filterTimelineSessions(sorted, {
        alertsOnly,
        app: appFilterExe,
        query: deferredSearchQuery,
        days: jumpRangeBounds,
      }),
    [sorted, alertsOnly, appFilterExe, deferredSearchQuery, jumpRangeBounds],
  );
  // One signed-in user across the list says nothing per row; name users only when they differ.
  const showUser = useMemo(
    () => new Set(filteredSorted.map((s) => s.user).filter(Boolean)).size > 1,
    [filteredSorted],
  );
  const dayGroups = useMemo(() => groupSessionsByDay(filteredSorted), [filteredSorted]);

  /** Rows are rendered in slices so a long history does not mount thousands at once. */
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);

  const { setJumpRangeValue } = filters;
  const onJumpRangeChange = useCallback(
    (value: ActivityDateValue) => setJumpRangeValue(value),
    [setJumpRangeValue],
  );

  // The session closest to the highlight timestamp (within the filtered list).
  const highlightIndex = useMemo(
    () => findHighlightIndex(filteredSorted, highlightTimestamp),
    [filteredSorted, highlightTimestamp],
  );
  const renderLimit = Math.max(visibleCount, highlightIndex + 1);

  const lastScrolledTimestamp = useRef<string | null>(null);
  useEffect(() => {
    if (highlightIndex < 0 || !highlightTimestamp) return;
    if (lastScrolledTimestamp.current === highlightTimestamp) return;
    lastScrolledTimestamp.current = highlightTimestamp;

    const id = filteredSorted[highlightIndex]?.id;
    const timer = setTimeout(() => {
      if (id)
        document
          .getElementById(`vtl-s-${id}`)
          ?.scrollIntoView({ behavior: "smooth", block: "center" });
    }, 200);
    return () => clearTimeout(timer);
  }, [highlightIndex, highlightTimestamp, filteredSorted]);

  const focusSession = useCallback(
    (id: string) => {
      const idx = filteredSorted.findIndex((x) => x.id === id);
      if (idx >= 0) setVisibleCount((c) => Math.max(c, idx + 1));
      setFocusedId(id);
      window.setTimeout(() => {
        document
          .getElementById(`vtl-s-${id}`)
          ?.scrollIntoView({ behavior: "smooth", block: "center" });
      }, 50);
    },
    [filteredSorted],
  );

  const hasHiddenRows = renderLimit < filteredSorted.length;
  const canAutoLoadMore = allowAutoLoad({
    onLoadMore,
    hasMoreOlder,
    loadingMore,
    loading,
    alertsOnly,
    jumpRangeValue,
    searchQuery,
  });

  // Infinite scroll: when the vantyr becomes visible, load older history in batches.
  useEffect(() => {
    const el = loadMoreVantyrRef.current;
    if (!el) return;

    const obs = new IntersectionObserver(
      (entries) => {
        const hit = entries.some((e) => e.isIntersecting);
        if (!hit) return;
        if (hasHiddenRows) {
          setVisibleCount((c) => c + PAGE_SIZE);
          return;
        }
        if (!canAutoLoadMore) return;
        const now = Date.now();
        // Debounce auto loads to avoid rapid-fire calls while layout shifts.
        if (now - lastAutoLoadMoreAtMsRef.current < 900) return;
        lastAutoLoadMoreAtMsRef.current = now;
        onLoadMore?.();
      },
      { root: null, rootMargin: "900px 0px", threshold: 0.01 },
    );
    obs.observe(el);
    return () => obs.disconnect();
  }, [onLoadMore, canAutoLoadMore, hasHiddenRows]);

  const headerDesc = useMemo(() => {
    const base = isFiltered
      ? `${filteredSorted.length} of ${sorted.length} sessions`
      : `${sorted.length} sessions`;
    return `${base}${highlightTimestamp ? " / at alert time" : ""}`;
  }, [filteredSorted.length, sorted.length, isFiltered, highlightTimestamp]);

  if (loading && sessions.length === 0) {
    return (
      <div className="flex justify-center px-5 py-16">
        <Spinner className="size-6" />
      </div>
    );
  }

  if (sessions.length === 0) {
    return (
      <div className="grid justify-items-center gap-3 px-5 py-16 text-center">
        <p className="text-sm text-muted-foreground">No activity recorded yet.</p>
        {onRefresh && (
          <Button variant="outline" onClick={onRefresh}>
            Refresh
          </Button>
        )}
      </div>
    );
  }

  return (
    <>
      <section className="flex flex-col gap-5">
        <ActivityFilterBar
          filters={filters}
          summary={headerDesc}
          loading={Boolean(loading)}
          onRefresh={onRefresh}
          onJumpRangeChange={onJumpRangeChange}
        />

        {filteredSorted.length === 0 ? (
          <div className="grid justify-items-center gap-3 py-10 text-center">
            <p className="text-sm text-muted-foreground">No loaded sessions match these filters.</p>
            <div className="flex flex-wrap justify-center gap-2">
              <Button variant="outline" onClick={filters.clearFilters}>
                Clear filters
              </Button>
              {hasMoreOlder && onLoadMore && (
                <Button
                  variant="ghost"
                  onClick={onLoadMore}
                  disabled={loadingMore || Boolean(loading)}
                >
                  {loadingMore && <Spinner />} Load older activity
                </Button>
              )}
            </div>
          </div>
        ) : (
          <>
            <TimelineRows
              dayGroups={dayGroups}
              renderLimit={renderLimit}
              highlightIndex={highlightIndex}
              highlightTimestamp={highlightTimestamp}
              focusedId={focusedId}
              agentId={agentId}
              showUser={showUser}
              onSelect={focusSession}
              onOpenScreenshot={setScreenshotModalId}
              filters={filters}
            />
            {/* Sentinel: reveals more rows, then loads older history (always present so the observer attaches). */}
            <div ref={loadMoreVantyrRef} className="h-px" />
            <TimelineLoadMore
              hidden={hasHiddenRows}
              reveal={() => setVisibleCount((count) => count + PAGE_SIZE)}
              onLoadMore={onLoadMore}
              jumpRangeValue={jumpRangeValue}
              alertsOnly={alertsOnly}
              searchQuery={searchQuery}
              hasMoreOlder={hasMoreOlder}
              loadingMore={loadingMore}
              loading={Boolean(loading)}
            />
          </>
        )}
      </section>
      <ScreenshotDialog
        title="Alert screenshot"
        eventId={screenshotModalId}
        onClose={() => setScreenshotModalId(null)}
      />
    </>
  );
}

type RowContext = {
  highlightIndex: number;
  highlightTimestamp?: string | null;
  focusedId: string | null;
  agentId?: string;
  showUser: boolean;
  onOpenScreenshot: (id: number) => void;
  filters: ActivityFilters;
};

function TimelineRows({
  dayGroups,
  renderLimit,
  onSelect,
  ...context
}: RowContext & {
  dayGroups: ReturnType<typeof groupSessionsByDay>;
  renderLimit: number;
  onSelect: (id: string) => void;
}) {
  let remaining = renderLimit;
  const visibleGroups = [];
  for (const group of dayGroups) {
    if (remaining <= 0) break;
    const visible = group.items.slice(0, remaining);
    remaining -= visible.length;
    if (visible.length) visibleGroups.push({ ...group, visible });
  }
  return (
    <div className="space-y-6">
      {visibleGroups.map((group) => (
        <DayCard key={group.dayKey} group={group} onSelect={onSelect} context={context} />
      ))}
    </div>
  );
}

type DayItems = ReturnType<typeof groupSessionsByDay>[number];

/** One day: how long the device was used, the day drawn to scale, then what happened. */
function DayCard({
  group,
  onSelect,
  context,
}: {
  group: DayItems & { visible: DayItems["items"] };
  onSelect: (id: string) => void;
  context: RowContext;
}) {
  const sessions = useMemo(() => group.items.map((item) => item.session), [group.items]);
  const stats = useMemo(() => computeDayStats(sessions), [sessions]);
  const items = useMemo(() => foldTimeline(group.visible), [group.visible]);
  return (
    <SectionCard
      rows
      id={`vtl-day-${group.dayKey}`}
      title={group.label}
      action={
        stats.activeSecs >= 60 ? (
          <span className="text-sm text-muted-foreground tabular-nums">
            {formatDuration(stats.activeSecs)} active
          </span>
        ) : null
      }
    >
      <div className="px-5 py-4">
        <DayStrip
          agentId={context.agentId}
          sessions={sessions}
          stats={stats}
          selectedId={context.focusedId}
          appFilter={context.filters.appFilterExe}
          onSelect={(session) => onSelect(session.id)}
          onFilterApp={context.filters.toggleAppFilter}
        />
      </div>
      {items.map((item) => (
        <TimelineRow key={itemKey(item)} item={item} context={context} />
      ))}
    </SectionCard>
  );
}

function itemKey(item: TimelineItem): string {
  return item.kind === "quick" ? item.id : item.session.id;
}

function TimelineRow({ item, context }: { item: TimelineItem; context: RowContext }) {
  const isHighlighted = (idx: number) =>
    idx === context.highlightIndex && context.highlightTimestamp != null;
  const row = ({ session, idx }: { session: Session; idx: number }) => (
    <SessionRow
      key={session.id}
      session={session}
      highlighted={isHighlighted(idx)}
      focused={context.focusedId === session.id}
      onOpenScreenshot={context.onOpenScreenshot}
      agentId={context.agentId}
      onActivityDeepLink={context.filters.deepLinkToActivity}
      showUser={context.showUser}
    />
  );
  if (item.kind === "session") return row(item);
  if (item.kind === "absent")
    return (
      <div
        id={`vtl-s-${item.session.id}`}
        className="flex items-center gap-3 px-4 py-2 text-sm text-muted-foreground tabular-nums sm:gap-4 sm:px-5"
      >
        <span className="w-13 shrink-0 text-xs whitespace-nowrap sm:w-16">
          {fmtTime(item.session.startTime)}
        </span>
        <AppMark agentId={undefined} exeName={item.session.appName} name="" />
        <span className="flex-1">{item.session.appDisplayName}</span>
        <span className="shrink-0">{formatDuration(item.session.duration)}</span>
        {/* Keeps the durations of rows that open and rows that don't in one column. */}
        <span aria-hidden="true" className="w-4 shrink-0" />
      </div>
    );
  const holdsTarget = item.items.some(
    ({ session, idx }) => session.id === context.focusedId || isHighlighted(idx),
  );
  return (
    <QuickSwitches
      agentId={context.agentId}
      sessions={item.items.map((entry) => entry.session)}
      forceOpen={holdsTarget}
    >
      {item.items.map(row)}
    </QuickSwitches>
  );
}

function allowAutoLoad({
  onLoadMore,
  hasMoreOlder,
  loadingMore,
  loading,
  alertsOnly,
  jumpRangeValue,
  searchQuery,
}: Pick<ActivityTimelineProps, "onLoadMore" | "hasMoreOlder" | "loadingMore" | "loading"> &
  Pick<ActivityFilters, "alertsOnly" | "jumpRangeValue" | "searchQuery">) {
  return (
    Boolean(onLoadMore) &&
    hasMoreOlder &&
    !loadingMore &&
    !loading &&
    !alertsOnly &&
    !jumpRangeValue &&
    !searchQuery.trim()
  );
}

function TimelineLoadMore({
  hidden,
  reveal,
  onLoadMore,
  jumpRangeValue,
  alertsOnly,
  searchQuery,
  hasMoreOlder,
  loadingMore,
  loading,
}: {
  hidden: boolean;
  reveal: () => void;
  onLoadMore?: () => void;
  jumpRangeValue: ActivityDateValue;
  alertsOnly: boolean;
  searchQuery: string;
  hasMoreOlder: boolean;
  loadingMore: boolean;
  loading: boolean;
}) {
  return (
    <>
      {" "}
      {hidden ? (
        <div className="grid justify-items-center py-4">
          <Button variant="outline" onClick={reveal}>
            Show more
          </Button>
        </div>
      ) : onLoadMore && !jumpRangeValue && !alertsOnly && !searchQuery.trim() ? (
        <div className="grid justify-items-center gap-2 py-6 text-center">
          {hasMoreOlder ? (
            <Button
              variant="outline"
              onClick={onLoadMore}
              disabled={loadingMore || Boolean(loading)}
            >
              {loadingMore && <Spinner />} Load older
            </Button>
          ) : (
            <p className="text-xs text-muted-foreground">End of activity.</p>
          )}
        </div>
      ) : null}
    </>
  );
}
