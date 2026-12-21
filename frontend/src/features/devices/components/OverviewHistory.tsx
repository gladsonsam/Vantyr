import { useId, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { AppWindow, ChevronLeft, ChevronRight } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { recallQueries } from "@/api/queries/recall";
import type { ScreenFrame } from "@/api/types";
import { AppIcon } from "@/components/common/AppIcon";
import {
  formatDuration,
  type Session,
} from "@/features/activity/sessionAggregator";
import { Input } from "@vantyr/ui/components/input";
import { RecallImage } from "@/features/recall/components/RecallImage";
import { useRecallPreferenceKey } from "@/features/recall/hooks/useRecallPreferenceKey";
import {
  dayIn,
  dayRange,
  timeIn,
  todayIso,
} from "@/features/recall/lib/recallFormat";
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
  lastSeen: string;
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
  lastSeen,
  onReview,
  hasMore,
  loadingMore,
  onLoadMore,
}: Props) {
  const dateId = useId();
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
  const [reviewRange, setReviewRange] = useState<{
    fromMs: number;
    toMs: number;
  } | null>(null);
  const today = todayIso(timezone ?? undefined);
  const latestSession = sessions.reduce<Session | null>(
    (best, s) => (!best || s.endTime > best.endTime ? s : best),
    null,
  );
  const lastActivityDay = latestSession
    ? dayIn(timezone, latestSession.endTime.getTime())
    : null;
  const recordedDay = coverage.data?.days
    .filter((d) => d.frame_count > 0 && d.day <= today)
    .map((d) => d.day)
    .sort()
    .pop();
  const defaultDay = online
    ? today
    : ([lastActivityDay, recordedDay]
        .filter((d): d is string => Boolean(d))
        .sort()
        .pop() ?? today);
  const day = chosenDay ?? defaultDay;
  const bounds = useMemo(() => dayRange(day, timezone), [day, timezone]);
  const daySessions = useMemo(
    () =>
      sessions
        .filter(
          (s) =>
            s.endTime.getTime() > bounds.fromMs &&
            s.startTime.getTime() < bounds.toMs,
        )
        .sort((a, b) => b.startTime.getTime() - a.startTime.getTime()),
    [sessions, bounds],
  );
  const selected =
    daySessions.find((s) => s.id === sessionId) ?? daySessions[0];
  const coverageDay = coverage.data?.days.find((d) => d.day === day);
  const lastCaptureMs = coverageDay?.last_ts
    ? Date.parse(coverageDay.last_ts)
    : bounds.toMs;
  // Without a session, show the latest quarter-hour with retained frames rather than an empty live range.
  const sessionFromMs = selected
    ? Math.max(bounds.fromMs, selected.startTime.getTime())
    : Math.max(bounds.fromMs, lastCaptureMs - 15 * 60_000);
  const sessionToMs = selected
    ? Math.min(
        bounds.toMs,
        Math.max(
          selected.endTime.getTime(),
          selected.startTime.getTime() + 1000,
        ),
      )
    : Math.min(bounds.toMs, lastCaptureMs + 1);
  const { fromMs, toMs } = reviewRange ?? {
    fromMs: sessionFromMs,
    toMs: sessionToMs,
  };
  const framesQuery = useQuery({
    queryKey: ["device-overview-frames", scope, agentId, fromMs, toMs],
    queryFn: () =>
      api.historyFrames(agentId, {
        from: new Date(fromMs).toISOString(),
        to: new Date(toMs).toISOString(),
        limit: 120,
      }),
    enabled: scope !== null,
    refetchInterval:
      online && chosenDay === null && sessionId === null && frameId === null
        ? 30_000
        : false,
  });
  const frames = framesQuery.data?.frames ?? [];
  const current =
    frames.find((f) => f.id === frameId) ?? frames[frames.length - 1];
  const currentIndex = current
    ? frames.findIndex((f) => f.id === current.id)
    : -1;
  const thumbnails = sampleFrames(frames, 4);
  const changeDay = (next: string) => {
    setChosenDay(next);
    setReviewRange(null);
    setSessionId(null);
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
      action={
        <div className="min-w-0">
          <label htmlFor={dateId} className="sr-only">
            Activity date
          </label>
          <Input
            id={dateId}
            type="date"
            className="w-36 min-w-0"
            value={day}
            max={today}
            onChange={(event) => {
              if (event.target.validity.valid && event.target.value)
                changeDay(event.target.value);
            }}
          />
        </div>
      }
    >
      {!online ? (
        <div className="text-sm text-muted-foreground">
          Offline · Last seen {lastSeen}
        </div>
      ) : null}
      <div className="grid min-w-0 gap-6 lg:grid-cols-2">
        <section aria-label="Activity sessions" className="min-w-0 space-y-3">
          {loading ? (
            <div
              className="flex items-center gap-2 text-sm text-muted-foreground"
              role="status"
            >
              <Spinner /> Loading activity…
            </div>
          ) : null}
          <div
            className={cn(
              "space-y-1",
              daySessions.length > 0 &&
                "rounded-xl border border-border/70 bg-card/55 p-1",
            )}
          >
            {daySessions.slice(0, 12).map((session) => (
              <Button
                key={session.id}
                variant={session.id === selected?.id ? "secondary" : "ghost"}
                className="h-auto w-full justify-start gap-3 whitespace-normal px-3 py-3 text-left"
                aria-pressed={session.id === selected?.id}
                onClick={() => {
                  setChosenDay(day);
                  setReviewRange({
                    fromMs: Math.max(
                      bounds.fromMs,
                      session.startTime.getTime(),
                    ),
                    toMs: Math.min(
                      bounds.toMs,
                      Math.max(
                        session.endTime.getTime(),
                        session.startTime.getTime() + 1000,
                      ),
                    ),
                  });
                  setSessionId(session.id);
                  setFrameId(null);
                  onReview();
                }}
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
                  fallback={
                    <AppWindow
                      className="size-5 text-muted-foreground"
                      aria-hidden="true"
                    />
                  }
                />
                <span className="min-w-0 flex-1">
                  <span className="block truncate">
                    {session.windowTitle ||
                      prettyAppLabel({
                        exeName: session.appName,
                        appDisplay: session.appDisplayName,
                      })}
                  </span>
                  <span className="block truncate text-xs font-normal text-muted-foreground">
                    {prettyAppLabel({
                      exeName: session.appName,
                      appDisplay: session.appDisplayName,
                    })}{" "}
                    · {formatDuration(session.duration)}
                  </span>
                </span>
              </Button>
            ))}
          </div>
          {!loading && daySessions.length === 0 ? (
            <div
              className="flex items-center justify-center rounded-xl border border-dashed border-border/70 bg-card/30 p-5 text-sm text-muted-foreground max-lg:min-h-24 lg:aspect-video"
              role="status"
            >
              No activity loaded for this day.
            </div>
          ) : null}
          <div className="flex flex-wrap gap-2">
            {hasMore ? (
              <Button
                variant="outline"
                size="sm"
                disabled={loadingMore}
                onClick={onLoadMore}
              >
                {loadingMore ? <Spinner /> : null}Load older activity
              </Button>
            ) : null}
            <Button
              variant="ghost"
              size="sm"
              nativeButton={false}
              render={
                <Link
                  to={`${base}/agent?tab=activity&at=${encodeURIComponent(new Date(bounds.fromMs).toISOString())}`}
                />
              }
            >
              All activity
            </Button>
          </div>
        </section>
        <section aria-label="Recall captures" className="min-w-0 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h4 className="text-sm font-medium">Recall</h4>
            {current ? (
              <time
                dateTime={current.captured_at}
                className="text-xs text-muted-foreground"
              >
                {timeIn(timezone, current.captured_at)} · Display{" "}
                {current.monitor + 1}
              </time>
            ) : null}
          </div>
          {framesQuery.isError ? (
            <div
              role="alert"
              className="space-y-3 rounded-xl border border-border/70 bg-card/55 p-5 text-sm"
            >
              <p>Couldn’t load captures.</p>
              <Button
                variant="outline"
                size="sm"
                onClick={() => void framesQuery.refetch()}
              >
                Retry
              </Button>
            </div>
          ) : current ? (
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
          ) : (
            <div
              className="flex aspect-video items-center justify-center rounded-xl border border-border/70 bg-card/55 p-5 text-sm text-muted-foreground"
              role="status"
            >
              {framesQuery.isPending ? (
                <>
                  <Spinner className="mr-2" />
                  Loading captures…
                </>
              ) : (
                "No captures in this session or range."
              )}
            </div>
          )}
          {thumbnails.length > 0 ? (
            <div className="grid grid-cols-4 gap-2">
              {thumbnails.map((frame) => (
                <Button
                  key={frame.id}
                  variant={frame.id === current?.id ? "secondary" : "ghost"}
                  aria-pressed={frame.id === current?.id}
                  aria-label={`${timeIn(timezone, frame.captured_at)}, display ${frame.monitor + 1}`}
                  className="h-auto min-w-0 flex-col gap-1 p-1"
                  onClick={() => chooseFrame(frame)}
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
                  <span className="text-xs tabular-nums">
                    {timeIn(timezone, frame.captured_at)}
                  </span>
                </Button>
              ))}
            </div>
          ) : null}
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="outline"
              size="icon-sm"
              aria-label="Previous capture"
              disabled={currentIndex <= 0}
              onClick={() => {
                if (frames[currentIndex - 1])
                  chooseFrame(frames[currentIndex - 1]);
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
                if (frames[currentIndex + 1])
                  chooseFrame(frames[currentIndex + 1]);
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
          {framesQuery.data?.has_more ? (
            <p className="text-xs text-muted-foreground">
              Showing the first {frames.length} captures. Open Recall for the
              full range.
            </p>
          ) : null}
          {coverage.isError ? (
            <p className="text-xs text-muted-foreground">
              Recorded dates unavailable.
            </p>
          ) : null}
        </section>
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
