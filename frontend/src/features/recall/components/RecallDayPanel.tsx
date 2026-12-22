import { useMemo, useState } from "react";
import { Spinner } from "@vantyr/ui/components/spinner";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { AppMark } from "@/features/activity/AppMark";
import type { ActivitySegment } from "@/api/types";
import { prettyAppLabel } from "@/lib/appNames";
import {
  catColor,
  catLabel,
  formatDuration,
  parseDayLocal,
  timeIn,
  timeTicks,
} from "@/features/recall/lib/recallFormat";
import type { RecallDayContext } from "./RecallView";

/** Shorter stretches are alt-tab noise in a list; the strip still draws them. */
const MIN_SESSION_MS = 60 * 1000;
const FIRST_SESSIONS = 12;
const HOUR_MS = 3_600_000;

function durationMs(s: Pick<ActivitySegment, "start_ts" | "end_ts">): number {
  return Math.max(0, Date.parse(s.end_ts) - Date.parse(s.start_ts));
}

function appName(app: string | null): string {
  return app ? prettyAppLabel({ exeName: app }) : "Unknown app";
}

/** What happened on the day being replayed. Everything here seeks the player. */
export function RecallDayPanel(context: RecallDayContext) {
  const { agentId, day, segments, loading, dayError } = context;
  const ordered = useMemo(
    () =>
      segments
        .filter((s) => durationMs(s) > 0)
        .sort((a, b) => Date.parse(a.start_ts) - Date.parse(b.start_ts)),
    [segments],
  );
  const title = parseDayLocal(day).toLocaleDateString([], {
    weekday: "long",
    month: "long",
    day: "numeric",
  });
  if (loading || ordered.length === 0)
    return (
      <SectionCard title={title} rows>
        {loading ? (
          <div className="flex justify-center py-6">
            <Spinner aria-label="Loading the day" />
          </div>
        ) : (
          <SectionEmpty>
            {dayError ? "Couldn’t load this day’s activity" : "No activity on this day"}
          </SectionEmpty>
        )}
      </SectionCard>
    );
  return <DayCard key={`${agentId}:${day}`} {...context} segments={ordered} title={title} />;
}

const ALL = "all";

/** The day drawn to scale, then what was open and when. */
function DayCard({
  title,
  agentId,
  summary,
  segments,
  timezone,
  onSeek,
}: RecallDayContext & { title: string }) {
  const [filter, setFilter] = useState(ALL);
  const active =
    summary?.totals.active_seconds ?? segments.reduce((sum, s) => sum + durationMs(s) / 1000, 0);
  const sessions = segments.filter((s) => durationMs(s) >= MIN_SESSION_MS);
  const apps = [...new Set(sessions.map((s) => s.app ?? ""))];
  // An app that left the list when the day was reloaded no longer filters it.
  const app = apps.includes(filter) ? filter : ALL;
  const matching = app === ALL ? sessions : sessions.filter((s) => (s.app ?? "") === app);
  return (
    <SectionCard
      title={title}
      rows
      action={
        <div className="flex items-center gap-4">
          <span className="text-sm text-muted-foreground tabular-nums">
            {formatDuration(active)} active
          </span>
          {apps.length > 1 ? <AppFilter apps={apps} value={app} onChange={setFilter} /> : null}
        </div>
      }
    >
      <div className="p-5">
        <SegmentStrip segments={segments} timezone={timezone} onSeek={onSeek} />
      </div>
      <SessionRows
        key={app}
        agentId={agentId}
        sessions={matching}
        timezone={timezone}
        onSeek={onSeek}
      />
    </SectionCard>
  );
}

function AppFilter({
  apps,
  value,
  onChange,
}: {
  apps: readonly string[];
  value: string;
  onChange: (app: string) => void;
}) {
  return (
    <Select value={value} onValueChange={(next) => onChange(next ?? ALL)}>
      <SelectTrigger size="sm" aria-label="App" className="max-w-48">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={ALL}>All apps</SelectItem>
        {apps.map((name) => (
          <SelectItem key={name} value={name}>
            {appName(name || null)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

/** The day to scale, coloured by kind of work, with the kinds named and totalled under it. */
function SegmentStrip({
  segments,
  timezone,
  onSeek,
}: Pick<RecallDayContext, "segments" | "timezone" | "onSeek">) {
  const from = Math.floor(Date.parse(segments[0].start_ts) / HOUR_MS) * HOUR_MS;
  const lastEnd = Math.max(...segments.map((s) => Date.parse(s.end_ts)));
  const to = Math.ceil(lastEnd / HOUR_MS) * HOUR_MS;
  const place = (ms: number) => ((ms - from) / (to - from)) * 100;
  const kinds = new Map<string, number>();
  for (const s of segments) kinds.set(s.category, (kinds.get(s.category) ?? 0) + durationMs(s));
  return (
    <div className="flex flex-col gap-3">
      <div aria-hidden="true">
        <div className="relative h-8 overflow-hidden rounded-lg bg-muted/50">
          {segments.map((s) => (
            <button
              key={s.id}
              type="button"
              tabIndex={-1}
              title={`${s.title || appName(s.app)}, ${timeIn(timezone, s.start_ts)}, ${formatDuration(durationMs(s) / 1000)}`}
              onClick={() => onSeek(s.start_ts)}
              className="absolute inset-y-0 cursor-pointer hover:brightness-125"
              style={{
                left: `${place(Date.parse(s.start_ts))}%`,
                width: `${Math.max(0.3, (durationMs(s) / (to - from)) * 100)}%`,
                background: catColor(s.category),
              }}
            />
          ))}
        </div>
        <div className="relative mt-1.5 h-4 text-xs text-muted-foreground tabular-nums">
          {timeTicks(from, to, timezone).map(({ ms, label }) => (
            <span
              key={ms}
              style={{ left: `${place(ms)}%` }}
              className="absolute -translate-x-1/2 whitespace-nowrap first:translate-x-0 last:-translate-x-full max-sm:nth-[2n]:hidden"
            >
              {label}
            </span>
          ))}
        </div>
      </div>
      <ul className="flex flex-wrap gap-x-5 gap-y-1.5 text-sm">
        {[...kinds]
          .sort((a, b) => b[1] - a[1])
          .map(([kind, ms]) => (
            <li key={kind} className="flex items-center gap-2">
              <span
                aria-hidden="true"
                className="h-4 w-1 rounded-full"
                style={{ background: catColor(kind) }}
              />
              {catLabel(kind)}
              <span className="text-muted-foreground tabular-nums">
                {formatDuration(ms / 1000)}
              </span>
            </li>
          ))}
      </ul>
    </div>
  );
}

function SessionRows({
  agentId,
  sessions,
  timezone,
  onSeek,
}: Pick<RecallDayContext, "agentId" | "timezone" | "onSeek"> & {
  sessions: readonly ActivitySegment[];
}) {
  const [showAll, setShowAll] = useState(false);
  return (
    <>
      {(showAll ? sessions : sessions.slice(0, FIRST_SESSIONS)).map((s) => (
        <button
          key={s.id}
          type="button"
          onClick={() => onSeek(s.start_ts)}
          className="flex min-h-12 w-full cursor-pointer items-center gap-3 px-5 py-2 text-left text-sm outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        >
          <span className="w-18 shrink-0 text-muted-foreground tabular-nums">
            {timeIn(timezone, s.start_ts)}
          </span>
          <AppMark agentId={agentId} exeName={s.app ?? ""} name={appName(s.app)} size={20} />
          <span className="min-w-0 flex-1 truncate">{s.title || s.summary || appName(s.app)}</span>
          <span className="w-36 shrink-0 truncate text-muted-foreground max-md:hidden">
            {appName(s.app)}
          </span>
          <span className="w-16 shrink-0 text-right text-muted-foreground tabular-nums">
            {formatDuration(durationMs(s) / 1000)}
          </span>
        </button>
      ))}
      {!showAll && sessions.length > FIRST_SESSIONS ? (
        <button
          type="button"
          onClick={() => setShowAll(true)}
          className="h-11 w-full cursor-pointer text-sm text-muted-foreground outline-none hover:bg-muted/40 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        >
          Show all {sessions.length}
        </button>
      ) : null}
    </>
  );
}
