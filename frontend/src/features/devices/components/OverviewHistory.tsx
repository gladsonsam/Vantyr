import { useId, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { AppWindow, ChevronLeft, ChevronRight } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { recallQueries } from "@/api/queries/recall";
import type { HistoryDaysResponse, ScreenFrame } from "@/api/types";
import { AppIcon } from "@/components/common/AppIcon";
import { formatDuration, type Session } from "@/features/activity/sessionAggregator";
import { Input } from "@vantyr/ui/components/input";
import { RecallImage } from "@/features/recall/components/RecallImage";
import { useRecallPreferenceKey } from "@/features/recall/hooks/useRecallPreferenceKey";
import { dayIn, dayRange, timeIn, todayIso } from "@/features/recall/lib/recallFormat";
import { recallPageHref } from "@/features/recall/lib/recallUrl";
import { prettyAppLabel } from "@/lib/appNames";
import { cn } from "@/lib/utils";
import { OverviewCard } from "./OverviewCard";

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

/** A bounded preview of recent sessions and their captures; full history stays in the Agent tools. */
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
  const scope = useRecallPreferenceKey(agentId);
  const coverage = useQuery({
    ...recallQueries.days(agentId, scope),
    enabled: scope !== null,
    refetchInterval: online ? 30_000 : false,
  });
  const timezone = coverage.data?.timezone ?? null;
  const [chosenDay, setChosenDay] = useState<string | null>(null);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [frameId, setFrameId] = useState<number | null>(null);
  const [reviewRange, setReviewRange] = useState<Range | null>(null);
  const today = todayIso(timezone ?? undefined);
  const defaultDay = online
    ? today
    : lastRecordedDay(sessions, coverage.data?.days, timezone, today);
  const day = chosenDay ?? defaultDay;
  const bounds = useMemo(() => dayRange(day, timezone), [day, timezone]);
  const daySessions = useMemo(
    () =>
      sessions
        .filter((s) => s.endTime.getTime() > bounds.fromMs && s.startTime.getTime() < bounds.toMs)
        .sort((a, b) => b.startTime.getTime() - a.startTime.getTime()),
    [sessions, bounds],
  );
  const selected = daySessions.find((s) => s.id === sessionId) ?? daySessions[0];
  const sessionRange = selected
    ? rangeOfSession(selected, bounds)
    : latestCaptureRange(coverage.data?.days, day, bounds);
  const { fromMs, toMs } = reviewRange ?? sessionRange;
  const following = online && [chosenDay, sessionId, frameId].every((choice) => choice === null);
  const framesQuery = useRangeFrames(agentId, scope, { fromMs, toMs }, following);
  const frames = framesQuery.data?.frames ?? [];
  const current = frames.find((f) => f.id === frameId) ?? frames[frames.length - 1];
  const changeDay = (next: string) => {
    setChosenDay(next);
    setReviewRange(null);
    setSessionId(null);
    setFrameId(null);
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
    setSessionId(selected?.id ?? null);
    setReviewRange({ fromMs, toMs });
    setFrameId(frame.id);
    onReview();
  };

  return (
    <OverviewCard
      title="Activity"
      action={<DayPicker day={day} today={today} onChange={changeDay} />}
    >
      <div className="grid min-w-0 gap-6 lg:grid-cols-2">
        <SessionList
          agentId={agentId}
          timezone={timezone}
          sessions={daySessions}
          selectedId={selected?.id}
          loading={loading}
          onChoose={chooseSession}
          hasMore={hasMore}
          loadingMore={loadingMore}
          onLoadMore={onLoadMore}
          allActivityHref={`${base}/agent?tab=activity&at=${encodeURIComponent(new Date(bounds.fromMs).toISOString())}`}
        />
        <Captures
          agentId={agentId}
          timezone={timezone}
          frames={frames}
          current={current}
          fromMs={fromMs}
          loading={framesQuery.isPending}
          failed={framesQuery.isError}
          onRetry={() => void framesQuery.refetch()}
          truncated={framesQuery.data?.has_more ?? false}
          datesFailed={coverage.isError}
          onChoose={chooseFrame}
        />
      </div>
    </OverviewCard>
  );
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
  const lastEnd = Math.max(...sessions.map((s) => s.endTime.getTime()));
  const captured = (recorded ?? [])
    .filter((d) => d.frame_count > 0 && d.day <= today)
    .map((d) => d.day);
  const days = sessions.length > 0 ? [...captured, dayIn(timezone, lastEnd)] : captured;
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

/** Without a session, show the latest quarter-hour with retained frames rather than an empty live range. */
function latestCaptureRange(
  recorded: HistoryDaysResponse["days"] | undefined,
  day: string,
  bounds: Range,
): Range {
  const lastAt = recorded?.find((d) => d.day === day)?.last_ts;
  const lastMs = lastAt ? Date.parse(lastAt) : bounds.toMs;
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

function DayPicker({
  day,
  today,
  onChange,
}: {
  day: string;
  today: string;
  onChange: (day: string) => void;
}) {
  const id = useId();
  return (
    <div className="min-w-0">
      <label htmlFor={id} className="sr-only">
        Activity date
      </label>
      <Input
        id={id}
        type="date"
        className="w-36 min-w-0"
        value={day}
        max={today}
        onChange={(event) => {
          if (event.target.validity.valid && event.target.value) onChange(event.target.value);
        }}
      />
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
  hasMore,
  loadingMore,
  onLoadMore,
  allActivityHref,
}: {
  agentId: string;
  timezone: string | null;
  sessions: Session[];
  selectedId: string | undefined;
  loading: boolean;
  onChoose: (session: Session) => void;
  hasMore: boolean;
  loadingMore: boolean;
  onLoadMore: () => void;
  allActivityHref: string;
}) {
  return (
    <section aria-label="Activity sessions" className="min-w-0 space-y-3">
      {loading ? (
        <div className="flex items-center gap-2 text-sm text-muted-foreground" role="status">
          <Spinner /> Loading activity…
        </div>
      ) : null}
      <div
        className={cn(
          "space-y-1",
          sessions.length > 0 && "rounded-xl border border-border/70 bg-card/55 p-1",
        )}
      >
        {sessions.slice(0, 12).map((session) => (
          <SessionRow
            key={session.id}
            agentId={agentId}
            timezone={timezone}
            session={session}
            selected={session.id === selectedId}
            onChoose={() => onChoose(session)}
          />
        ))}
      </div>
      {!loading && sessions.length === 0 ? (
        <div
          className="flex items-center justify-center rounded-xl border border-dashed border-border/70 bg-card/30 p-5 text-sm text-muted-foreground max-lg:min-h-24 lg:aspect-video"
          role="status"
        >
          No activity loaded for this day.
        </div>
      ) : null}
      <div className="flex flex-wrap gap-2">
        {hasMore ? (
          <Button variant="outline" size="sm" disabled={loadingMore} onClick={onLoadMore}>
            {loadingMore ? <Spinner /> : null}Load older activity
          </Button>
        ) : null}
        <Button
          variant="ghost"
          size="sm"
          nativeButton={false}
          render={<Link to={allActivityHref} />}
        >
          All activity
        </Button>
      </div>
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
  const app = prettyAppLabel({ exeName: session.appName, appDisplay: session.appDisplayName });
  return (
    <Button
      variant={selected ? "secondary" : "ghost"}
      className="h-auto w-full justify-start gap-3 whitespace-normal px-3 py-3 text-left"
      aria-pressed={selected}
      onClick={onChoose}
    >
      <time
        className="w-16 shrink-0 text-xs tabular-nums text-muted-foreground"
        dateTime={session.startTime.toISOString()}
      >
        {timeIn(timezone, session.startTime.toISOString())}
      </time>
      <AppIcon
        agentId={agentId}
        exeName={session.appName}
        size={22}
        fallback={<AppWindow className="size-5 text-muted-foreground" aria-hidden="true" />}
      />
      <span className="min-w-0 flex-1">
        <span className="block truncate">{session.windowTitle || app}</span>
        <span className="block truncate text-xs font-normal text-muted-foreground">
          {app}
          <span className="ml-2 tabular-nums">{formatDuration(session.duration)}</span>
        </span>
      </span>
    </Button>
  );
}

function Captures({
  agentId,
  timezone,
  frames,
  current,
  fromMs,
  loading,
  failed,
  onRetry,
  truncated,
  datesFailed,
  onChoose,
}: {
  agentId: string;
  timezone: string | null;
  frames: ScreenFrame[];
  current: ScreenFrame | undefined;
  fromMs: number;
  loading: boolean;
  failed: boolean;
  onRetry: () => void;
  truncated: boolean;
  datesFailed: boolean;
  onChoose: (frame: ScreenFrame) => void;
}) {
  const currentIndex = current ? frames.findIndex((f) => f.id === current.id) : -1;
  return (
    <section aria-label="Recall captures" className="min-w-0 space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h4 className="text-sm font-medium">Recall</h4>
        {current ? (
          <time dateTime={current.captured_at} className="text-xs text-muted-foreground">
            {timeIn(timezone, current.captured_at)}
            {current.monitor > 0 ? `, display ${current.monitor + 1}` : null}
          </time>
        ) : null}
      </div>
      <CaptureStage
        agentId={agentId}
        timezone={timezone}
        current={current}
        loading={loading}
        failed={failed}
        onRetry={onRetry}
      />
      <Thumbnails
        agentId={agentId}
        timezone={timezone}
        frames={frames}
        currentId={current?.id}
        onChoose={onChoose}
      />
      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="outline"
          size="icon-sm"
          aria-label="Previous capture"
          disabled={currentIndex <= 0}
          onClick={() => {
            if (frames[currentIndex - 1]) onChoose(frames[currentIndex - 1]);
          }}
        >
          <ChevronLeft />
        </Button>
        <Button
          variant="outline"
          size="icon-sm"
          aria-label="Next capture"
          disabled={currentIndex < 0 || currentIndex >= frames.length - 1}
          onClick={() => {
            if (frames[currentIndex + 1]) onChoose(frames[currentIndex + 1]);
          }}
        >
          <ChevronRight />
        </Button>
        <Button
          variant="ghost"
          size="sm"
          nativeButton={false}
          render={
            <Link
              to={recallPageHref(agentId, {
                at: current?.captured_at ?? new Date(fromMs).toISOString(),
                monitor: current?.monitor,
              })}
            />
          }
        >
          Open Recall
        </Button>
      </div>
      {truncated ? (
        <p className="text-xs text-muted-foreground">
          Showing the first {frames.length} captures. Open Recall for the full range.
        </p>
      ) : null}
      {datesFailed ? (
        <p className="text-xs text-muted-foreground">Recorded dates unavailable.</p>
      ) : null}
    </section>
  );
}

function CaptureStage({
  agentId,
  timezone,
  current,
  loading,
  failed,
  onRetry,
}: {
  agentId: string;
  timezone: string | null;
  current: ScreenFrame | undefined;
  loading: boolean;
  failed: boolean;
  onRetry: () => void;
}) {
  if (failed)
    return (
      <div
        role="alert"
        className="space-y-3 rounded-xl border border-border/70 bg-card/55 p-5 text-sm"
      >
        <p>Couldn’t load captures.</p>
        <Button variant="outline" size="sm" onClick={onRetry}>
          Retry
        </Button>
      </div>
    );
  if (current)
    return (
      <Link
        to={recallPageHref(agentId, {
          at: current.captured_at,
          monitor: current.monitor,
        })}
        aria-label={`Open Recall at ${timeIn(timezone, current.captured_at)}`}
        className="block overflow-hidden rounded-xl border border-border/70 bg-card/55 focus-visible:outline-2 focus-visible:outline-ring"
      >
        <RecallImage
          src={api.historyBlobUrl(agentId, current.id, 960)}
          style={{
            width: "100%",
            aspectRatio: "16/9",
            objectFit: "contain",
          }}
        />
      </Link>
    );
  return (
    <div
      className="flex aspect-video items-center justify-center rounded-xl border border-border/70 bg-card/55 p-5 text-sm text-muted-foreground"
      role="status"
    >
      {loading ? (
        <>
          <Spinner className="mr-2" />
          Loading captures…
        </>
      ) : (
        "No captures in this session or range."
      )}
    </div>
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
  currentId: number | undefined;
  onChoose: (frame: ScreenFrame) => void;
}) {
  const thumbnails = sampleFrames(frames, 4);
  if (thumbnails.length === 0) return null;
  return (
    <div className="grid grid-cols-4 gap-2">
      {thumbnails.map((frame) => (
        <Button
          key={frame.id}
          variant={frame.id === currentId ? "secondary" : "ghost"}
          aria-pressed={frame.id === currentId}
          aria-label={`${timeIn(timezone, frame.captured_at)}, display ${frame.monitor + 1}`}
          className="h-auto min-w-0 flex-col gap-1 p-1"
          onClick={() => onChoose(frame)}
        >
          <RecallImage
            loading="lazy"
            src={api.historyBlobUrl(agentId, frame.id, 160)}
            style={{
              width: "100%",
              aspectRatio: "16/9",
              objectFit: "contain",
              borderRadius: 4,
            }}
          />
          <span className="text-xs tabular-nums">{timeIn(timezone, frame.captured_at)}</span>
        </Button>
      ))}
    </div>
  );
}
