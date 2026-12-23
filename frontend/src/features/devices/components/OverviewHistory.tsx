import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { recallQueries } from "@/api/queries/recall";
import type { HistoryDaysResponse, ScreenFrame } from "@/api/types";
import { RetryButton } from "@/components/common/ActionNotice";
import { SectionCard } from "@/components/common/SectionCard";
import { activityBlocks, appNameOf, mainTitle } from "@/features/activity/activityBlocks";
import { AppMark } from "@/features/activity/AppMark";
import { DayStrip } from "@/features/activity/DayStrip";
import { computeDayStats } from "@/features/activity/dayStats";
import { isAbsent } from "@/features/activity/absence";
import { clipSessions, formatDuration, type Session } from "@/features/activity/sessionAggregator";
import { RecallImage } from "@/features/recall/components/RecallImage";
import { useRecallPreferenceKey } from "@/features/recall/hooks/useRecallPreferenceKey";
import {
  addCalendarDays,
  dayIn,
  dayRange,
  parseDayLocal,
  timeIn,
  todayIso,
} from "@/features/recall/lib/recallFormat";
import { recallPageHref } from "@/features/recall/lib/recallUrl";
import { cn } from "@/lib/utils";

interface Props {
  agentId: string;
  base: string;
  online: boolean;
  sessions: Session[];
  loading: boolean;
  onReview: () => void;
  hasMore: boolean;
  loadingMore: boolean;
  onLoadMore: () => void;
}

const LIST_ROWS = 7;
const NO_FRAMES: ScreenFrame[] = [];

/** One day on the device: the hours drawn to scale, what was open, and the screen at that moment. */
export function OverviewHistory({
  agentId,
  base,
  online,
  sessions,
  loading,
  onReview,
  hasMore,
  loadingMore,
  onLoadMore,
}: Props) {
  const { scope, days, timezone } = useRecordedDays(agentId, online);
  const [chosenDay, setChosenDay] = useState<string | null>(null);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [frameId, setFrameId] = useState<number | null>(null);
  const [reviewRange, setReviewRange] = useState<Range | null>(null);
  const [appFilter, setAppFilter] = useState<string | null>(null);
  const today = todayIso(timezone ?? undefined);
  const defaultDay = online ? today : lastRecordedDay(sessions, days, timezone, today);
  const day = chosenDay ?? defaultDay;
  const bounds = useMemo(() => dayRange(day, timezone), [day, timezone]);
  const { daySessions, stats, blocks } = useDaySessions(sessions, bounds, appFilter);
  const selected = daySessions.find((s) => s.id === sessionId) ?? null;
  const { fromMs, toMs } = reviewRange ?? latestCaptureRange(days, day, bounds, blocks[0]);
  const following = online && [chosenDay, sessionId, frameId].every((choice) => choice === null);
  const framesQuery = useRangeFrames(agentId, scope, { fromMs, toMs }, following);
  useOlderActivity({
    needed: hasMore && !loading && !loadingMore && startsAfter(sessions, bounds.fromMs),
    load: onLoadMore,
  });

  const changeDay = (next: string) => {
    setChosenDay(next);
    setReviewRange(null);
    setSessionId(null);
    setFrameId(null);
    setAppFilter(null);
    onReview();
  };
  const chooseSession = (session: Session) => {
    setChosenDay(day);
    setReviewRange(rangeOfSession(session, bounds));
    setSessionId(session.id);
    setFrameId(null);
    onReview();
  };
  const chooseFrame = (frame: ScreenFrame) => {
    setChosenDay(day);
    setReviewRange({ fromMs, toMs });
    setFrameId(frame.id);
    onReview();
  };

  const pending = loading || loadingMore;
  // Recall takes a column only on a day it recorded something, so an empty frame never does.
  const recorded = hasCaptures(days, day);
  return (
    <SectionCard
      title="Activity"
      action={<DayPicker day={day} today={today} onChange={changeDay} />}
      bodyClassName="space-y-5"
    >
      {daySessions.length > 0 ? (
        <DayStrip
          agentId={agentId}
          sessions={daySessions}
          stats={stats}
          bounds={bounds}
          selectedId={selected?.id}
          appFilter={appFilter}
          onSelect={chooseSession}
          onFilterApp={(exe) => setAppFilter((previous) => (previous === exe ? null : exe))}
        />
      ) : null}
      <div
        className={cn(
          "grid min-w-0 gap-x-8 gap-y-6",
          recorded && "lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]",
        )}
      >
        <SessionList
          agentId={agentId}
          timezone={timezone}
          sessions={blocks}
          selectedId={selected?.id}
          loading={pending}
          onChoose={chooseSession}
          allActivityHref={`${base}/agent?tab=activity&at=${encodeURIComponent(new Date(bounds.fromMs).toISOString())}`}
        />
        {recorded ? (
          <Captures
            agentId={agentId}
            timezone={timezone}
            frames={framesQuery.data?.frames ?? NO_FRAMES}
            frameId={frameId}
            loading={framesQuery.isPending}
            failed={framesQuery.isError}
            onRetry={() => void framesQuery.refetch()}
            onChoose={chooseFrame}
          />
        ) : null}
      </div>
    </SectionCard>
  );
}

/** The days Recall has pictures for, in the device's own time zone. */
function useRecordedDays(agentId: string, online: boolean) {
  const scope = useRecallPreferenceKey(agentId);
  const { data } = useQuery({
    ...recallQueries.days(agentId, scope),
    enabled: scope !== null,
    refetchInterval: online ? 30_000 : false,
  });
  return { scope, days: data?.days, timezone: data?.timezone ?? null };
}

function hasCaptures(days: HistoryDaysResponse["days"] | undefined, day: string): boolean {
  return days?.some((d) => d.day === day && d.frame_count > 0) ?? false;
}

/** What happened within `bounds`, newest first; the app filter narrows only the list. */
function useDaySessions(sessions: Session[], bounds: Range, appFilter: string | null) {
  const daySessions = useMemo(
    () =>
      clipSessions(sessions, { from: bounds.fromMs, to: bounds.toMs }).sort(
        (a, b) => b.startTime.getTime() - a.startTime.getTime(),
      ),
    [sessions, bounds],
  );
  const stats = useMemo(() => computeDayStats(daySessions), [daySessions]);
  const blocks = useMemo(() => {
    const all = activityBlocks(daySessions);
    return appFilter ? all.filter((s) => s.appName === appFilter) : all;
  }, [daySessions, appFilter]);
  return { daySessions, stats, blocks };
}

/** Everything loaded so far is newer than this moment. */
function startsAfter(sessions: Session[], ms: number): boolean {
  return sessions.every((s) => s.startTime.getTime() > ms);
}

/** Going back to a day that is not loaded yet fetches it, instead of asking for a button press. */
function useOlderActivity({ needed, load }: { needed: boolean; load: () => void }) {
  const latest = useRef(load);
  useEffect(() => {
    latest.current = load;
  }, [load]);
  useEffect(() => {
    if (needed) latest.current();
  }, [needed]);
}

function sampleFrames(frames: ScreenFrame[], count: number): ScreenFrame[] {
  if (frames.length <= count) return frames;
  return Array.from(
    { length: count },
    (_, i) => frames[Math.round((i * (frames.length - 1)) / (count - 1))],
  );
}

interface Range {
  fromMs: number;
  toMs: number;
}

/** The last day with either activity or a capture, for a device that is not reporting now. */
function lastRecordedDay(
  sessions: Session[],
  recorded: HistoryDaysResponse["days"] | undefined,
  timezone: string | null,
  today: string,
): string {
  const used = sessions.filter((s) => !isAbsent(s.appName));
  const lastEnd = Math.max(...used.map((s) => s.endTime.getTime()));
  const captured = (recorded ?? [])
    .filter((d) => d.frame_count > 0 && d.day <= today)
    .map((d) => d.day);
  const days = used.length > 0 ? [...captured, dayIn(timezone, lastEnd)] : captured;
  return days.sort().pop() ?? today;
}

/** A session's part of the day, at least a second long. */
function rangeOfSession(session: Session, bounds: Range): Range {
  const start = session.startTime.getTime();
  return {
    fromMs: Math.max(bounds.fromMs, start),
    toMs: Math.min(bounds.toMs, Math.max(session.endTime.getTime(), start + 1000)),
  };
}

/** Until a session is picked: the last quarter-hour that was recorded that day. */
function latestCaptureRange(
  recorded: HistoryDaysResponse["days"] | undefined,
  day: string,
  bounds: Range,
  latest: Session | undefined,
): Range {
  const lastAt = recorded?.find((d) => d.day === day)?.last_ts;
  const lastMs = lastAt ? Date.parse(lastAt) : (latest?.endTime.getTime() ?? bounds.toMs);
  return {
    fromMs: Math.max(bounds.fromMs, lastMs - 15 * 60_000),
    toMs: Math.min(bounds.toMs, lastMs + 1),
  };
}

/** The captures in a range; `following` keeps the latest range current. */
function useRangeFrames(
  agentId: string,
  scope: ReturnType<typeof useRecallPreferenceKey>,
  { fromMs, toMs }: Range,
  following: boolean,
) {
  return useQuery({
    queryKey: ["device-overview-frames", scope, agentId, fromMs, toMs],
    queryFn: () =>
      api.historyFrames(agentId, {
        from: new Date(fromMs).toISOString(),
        to: new Date(toMs).toISOString(),
        limit: 120,
      }),
    enabled: scope !== null,
    refetchInterval: following ? 30_000 : false,
  });
}

function dayLabel(day: string, today: string): string {
  if (day === today) return "Today";
  if (day === addCalendarDays(today, -1)) return "Yesterday";
  return parseDayLocal(day).toLocaleDateString([], {
    weekday: "short",
    day: "numeric",
    month: "short",
  });
}

/** Steps a day at a time; the label opens the browser's own calendar for a longer jump. */
function DayPicker({
  day,
  today,
  onChange,
}: {
  day: string;
  today: string;
  onChange: (day: string) => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <div className="-mr-2 flex items-center">
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label="Previous day"
        onClick={() => onChange(addCalendarDays(day, -1))}
      >
        <ChevronLeft />
      </Button>
      <div className="relative">
        <Button
          variant="ghost"
          size="sm"
          className="min-w-24 font-medium tabular-nums"
          onClick={() => input.current?.showPicker()}
        >
          {dayLabel(day, today)}
        </Button>
        <input
          ref={input}
          type="date"
          aria-label="Activity date"
          tabIndex={-1}
          className="pointer-events-none absolute inset-0 opacity-0"
          value={day}
          max={today}
          onChange={(event) => {
            if (event.target.validity.valid && event.target.value) onChange(event.target.value);
          }}
        />
      </div>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label="Next day"
        disabled={day >= today}
        onClick={() => onChange(addCalendarDays(day, 1))}
      >
        <ChevronRight />
      </Button>
    </div>
  );
}

function SessionList({
  agentId,
  timezone,
  sessions,
  selectedId,
  loading,
  onChoose,
  allActivityHref,
}: {
  agentId: string;
  timezone: string | null;
  sessions: Session[];
  selectedId: string | undefined;
  loading: boolean;
  onChoose: (session: Session) => void;
  allActivityHref: string;
}) {
  if (sessions.length === 0)
    return (
      <p
        role="status"
        className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground"
      >
        {loading ? <Spinner /> : null}
        {loading ? "Loading activity" : "Nothing recorded this day"}
      </p>
    );
  return (
    <section aria-label="Activity sessions" className="flex min-w-0 flex-col gap-2">
      <ul className="-mx-3">
        {sessions.slice(0, LIST_ROWS).map((session) => (
          <li key={session.id}>
            <SessionRow
              agentId={agentId}
              timezone={timezone}
              session={session}
              selected={session.id === selectedId}
              onChoose={() => onChoose(session)}
            />
          </li>
        ))}
      </ul>
      <Button
        variant="ghost"
        size="sm"
        className="-ml-3 self-start text-muted-foreground"
        nativeButton={false}
        render={<Link to={allActivityHref} />}
      >
        View all activity
        <ChevronRight />
      </Button>
    </section>
  );
}

function SessionRow({
  agentId,
  timezone,
  session,
  selected,
  onChoose,
}: {
  agentId: string;
  timezone: string | null;
  session: Session;
  selected: boolean;
  onChoose: () => void;
}) {
  const app = appNameOf(session);
  const title = useMemo(() => mainTitle(session), [session]);
  return (
    <button
      type="button"
      aria-pressed={selected}
      onClick={onChoose}
      className={cn(
        "flex w-full cursor-pointer items-center gap-3 rounded-lg px-3 py-2.5 text-left outline-none transition-colors hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring",
        selected && "bg-muted/60",
      )}
    >
      <AppMark agentId={agentId} exeName={session.appName} name={app} size={28} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm font-medium">{app}</span>
        {title ? (
          <span className="block truncate text-xs text-muted-foreground" title={title}>
            {title}
          </span>
        ) : null}
      </span>
      <span className="shrink-0 text-right">
        <span className="block text-sm tabular-nums">
          {session.duration > 0 ? formatDuration(session.duration) : ""}
        </span>
        <time
          className="block text-xs text-muted-foreground tabular-nums"
          dateTime={session.startTime.toISOString()}
        >
          {timeIn(timezone, session.startTime.toISOString())}
        </time>
      </span>
    </button>
  );
}

/** The screen at the chosen moment, with a few neighbours to step to. The picture opens Recall. */
function Captures({
  agentId,
  timezone,
  frames,
  frameId,
  loading,
  failed,
  onRetry,
  onChoose,
}: {
  agentId: string;
  timezone: string | null;
  frames: ScreenFrame[];
  /** The chosen picture; the newest one until one is chosen. */
  frameId: number | null;
  loading: boolean;
  failed: boolean;
  onRetry: () => void;
  onChoose: (frame: ScreenFrame) => void;
}) {
  const current = frames.find((f) => f.id === frameId) ?? frames[frames.length - 1];
  if (!current)
    return (
      <div
        role={failed ? "alert" : "status"}
        className="flex aspect-video flex-col items-center justify-center gap-3 rounded-lg bg-muted/30 text-sm text-muted-foreground"
      >
        {failed ? (
          <>
            Couldn’t load the recording
            <RetryButton onClick={onRetry} />
          </>
        ) : loading ? (
          <Spinner />
        ) : (
          "The screen wasn’t recorded then"
        )}
      </div>
    );
  return (
    <section aria-label="Recall captures" className="min-w-0 space-y-2">
      <Link
        to={recallPageHref(agentId, { at: current.captured_at, monitor: current.monitor })}
        aria-label={`Open Recall at ${timeIn(timezone, current.captured_at)}`}
        className="group/still relative block overflow-hidden rounded-lg bg-muted/30 focus-visible:outline-2 focus-visible:outline-ring"
      >
        <RecallImage
          src={api.historyBlobUrl(agentId, current.id, 960)}
          style={{ width: "100%", aspectRatio: "16/9", objectFit: "contain" }}
        />
        <span className="absolute inset-x-0 bottom-0 flex items-center justify-between bg-linear-to-t from-black/80 to-transparent px-3 pt-8 pb-2.5 text-xs font-medium text-white">
          <time dateTime={current.captured_at} className="tabular-nums">
            {timeIn(timezone, current.captured_at)}
          </time>
          <span className="flex items-center gap-1 opacity-80 transition-opacity group-hover/still:opacity-100">
            Recall <ChevronRight className="size-3.5" aria-hidden="true" />
          </span>
        </span>
      </Link>
      <Thumbnails
        agentId={agentId}
        timezone={timezone}
        frames={frames}
        currentId={current.id}
        onChoose={onChoose}
      />
    </section>
  );
}

function Thumbnails({
  agentId,
  timezone,
  frames,
  currentId,
  onChoose,
}: {
  agentId: string;
  timezone: string | null;
  frames: ScreenFrame[];
  currentId: number;
  onChoose: (frame: ScreenFrame) => void;
}) {
  const thumbnails = sampleFrames(frames, 5);
  if (thumbnails.length < 2) return null;
  return (
    <div className="grid grid-cols-5 gap-2">
      {thumbnails.map((frame) => (
        <button
          key={frame.id}
          type="button"
          aria-pressed={frame.id === currentId}
          aria-label={timeIn(timezone, frame.captured_at)}
          title={timeIn(timezone, frame.captured_at)}
          className={cn(
            "cursor-pointer overflow-hidden rounded-md bg-muted/30 opacity-60 outline-none transition-opacity hover:opacity-100 focus-visible:ring-2 focus-visible:ring-ring",
            frame.id === currentId && "opacity-100 ring-2 ring-primary",
          )}
          onClick={() => onChoose(frame)}
        >
          <RecallImage
            loading="lazy"
            src={api.historyBlobUrl(agentId, frame.id, 160)}
            style={{ width: "100%", aspectRatio: "16/9", objectFit: "cover" }}
          />
        </button>
      ))}
    </div>
  );
}
