import { useMemo } from "react";
import { cn } from "@/lib/utils";
import { AppMark } from "./AppMark";
import { appNameOf } from "./activityBlocks";
import { isAbsent } from "./absence";
import { appColor } from "./appColor";
import type { DayStats } from "./dayStats";
import { formatDuration, type Session } from "./sessionAggregator";
import { fmtHour, fmtTime } from "./sessionTimeline";

const HOUR_MS = 3_600_000;

interface Bounds {
  fromMs: number;
  toMs: number;
}

/** The hours the sessions cover, rounded out to whole hours, with a tick every few. */
function useHours(sessions: Session[], bounds: Bounds | undefined) {
  return useMemo(() => {
    const active = sessions.filter((s) => !isAbsent(s.appName));
    const spans = active.length > 0 ? active : sessions;
    const first = Math.min(...spans.map((s) => s.startTime.getTime()));
    const last = Math.max(...spans.map((s) => s.endTime.getTime()));
    const min = Math.max(first, bounds?.fromMs ?? first);
    const max = Math.min(last, bounds?.toMs ?? last);
    const start = Math.floor(min / HOUR_MS) * HOUR_MS;
    const end = Math.max(Math.ceil(max / HOUR_MS) * HOUR_MS, start + HOUR_MS);
    const hours = Math.round((end - start) / HOUR_MS);
    const step = hours > 16 ? 4 : hours > 6 ? 2 : 1;
    const ticks = Array.from(
      { length: Math.floor(hours / step) + 1 },
      (_, i) => start + i * step * HOUR_MS,
    );
    return { start, span: end - start, ticks };
  }, [sessions, bounds]);
}

/**
 * A day drawn to scale: each app in its colour along the hours, empty where nobody was there, with
 * the apps that took the most time named under it. The list below carries the same facts as text, so
 * this is for the eye and the mouse only.
 */
export function DayStrip({
  agentId,
  sessions,
  stats,
  bounds,
  selectedId,
  appFilter,
  onSelect,
  onFilterApp,
}: {
  agentId: string | undefined;
  sessions: Session[];
  stats: DayStats;
  /** Clips sessions that run over midnight. */
  bounds?: Bounds;
  selectedId?: string | null;
  appFilter: string | null;
  onSelect: (session: Session) => void;
  onFilterApp: (exe: string) => void;
}) {
  const { start, span, ticks } = useHours(sessions, bounds);
  const place = (ms: number) => Math.min(100, Math.max(0, ((ms - start) / span) * 100));
  const filter = appFilter?.toLowerCase();

  return (
    <div className="space-y-3">
      <div aria-hidden="true">
        <div className="relative h-8 overflow-hidden rounded-lg bg-muted/50">
          {sessions.map((s) => {
            if (isAbsent(s.appName)) return null;
            const left = place(s.startTime.getTime());
            const width = Math.max(place(s.endTime.getTime()) - left, 0.3);
            const alerted = Boolean(s.alertEvents?.length);
            return (
              <button
                key={s.id}
                type="button"
                tabIndex={-1}
                title={`${appNameOf(s)}, ${fmtTime(s.startTime)}, ${formatDuration(s.duration)}`}
                onClick={() => onSelect(s)}
                style={{ left: `${left}%`, width: `${width}%`, background: appColor(s.appName) }}
                className={cn(
                  "absolute inset-y-0 cursor-pointer transition-[opacity,filter] hover:brightness-125",
                  alerted && "shadow-[inset_0_4px_0_var(--destructive)]",
                  filter && s.appName.toLowerCase() !== filter && "opacity-20",
                  selectedId === s.id && "z-10 ring-2 ring-foreground ring-inset",
                )}
              />
            );
          })}
        </div>
        <div className="relative mt-1.5 h-4 text-xs text-muted-foreground tabular-nums">
          {ticks.map((t) => (
            <span
              key={t}
              style={{ left: `${place(t)}%` }}
              className="absolute -translate-x-1/2 whitespace-nowrap first:translate-x-0 last:-translate-x-full max-sm:nth-[2n]:hidden"
            >
              {fmtHour(new Date(t))}
            </span>
          ))}
        </div>
      </div>
      <TopApps agentId={agentId} stats={stats} filter={filter} onFilterApp={onFilterApp} />
    </div>
  );
}

function TopApps({
  agentId,
  stats,
  filter,
  onFilterApp,
}: {
  agentId: string | undefined;
  stats: DayStats;
  filter: string | undefined;
  onFilterApp: (exe: string) => void;
}) {
  const apps = stats.apps.filter((app) => app.secs >= 60).slice(0, 6);
  if (apps.length === 0) return null;
  return (
    <div role="group" aria-label="Filter by app" className="-mx-2 flex flex-wrap gap-1">
      {apps.map((app) => {
        const active = filter === app.exe.toLowerCase();
        return (
          <button
            key={app.exe}
            type="button"
            aria-pressed={active}
            onClick={() => onFilterApp(app.exe)}
            className={cn(
              "inline-flex h-9 cursor-pointer items-center gap-2 rounded-lg px-2 text-sm outline-none transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring",
              active && "bg-muted",
            )}
          >
            <span
              className="h-4 w-1 rounded-full"
              style={{ background: appColor(app.exe) }}
              aria-hidden="true"
            />
            <AppMark agentId={agentId} exeName={app.exe} name={app.name} size={18} />
            <span className="font-medium">{app.name}</span>
            <span className="text-muted-foreground tabular-nums">{formatDuration(app.secs)}</span>
          </button>
        );
      })}
    </div>
  );
}
