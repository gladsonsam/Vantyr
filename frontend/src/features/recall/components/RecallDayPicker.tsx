import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { CalendarDays, ChevronLeft, ChevronRight } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Popover, PopoverContent, PopoverTrigger } from "@vantyr/ui/components/popover";
import { useRecallEvidenceNote } from "@/features/recall/hooks/useRecallEvidenceNote";
import { recallQueries } from "@/api/queries/recall";
import type { HistoryDay } from "@/api/types";
import { cn } from "@/lib/utils";
import { addCalendarDays, parseDayLocal, todayIso } from "@/features/recall/lib/recallFormat";
import { recordedDays } from "@/features/recall/lib/recallDefaults";

interface RecallDayStepperProps {
  agentId: string;
  /** Selected calendar date in the recording device's zone. */
  day: string;
  onChange: (day: string) => void;
  timezone: string | null;
  /** Verified account/device scope from RecallView; null pauses requests. */
  coverageScope?: string | null;
}

const NO_DAYS: HistoryDay[] = [];

/** "Tue 22 Dec": short enough for a toolbar button, still names the weekday. */
function shortDayLabel(day: string): string {
  return parseDayLocal(day).toLocaleDateString([], {
    weekday: "short",
    day: "numeric",
    month: "short",
  });
}

function useRecordedDays({ agentId, day, timezone, coverageScope }: RecallDayStepperProps) {
  const query = useQuery({
    ...recallQueries.days(agentId, coverageScope),
    enabled: coverageScope !== null,
  });
  const days = query.data?.days ?? NO_DAYS;
  const today = todayIso(query.data?.timezone ?? timezone ?? undefined);
  const covered = useMemo(() => recordedDays(days, today), [days, today]);
  return {
    today,
    covered,
    failed: query.isError,
    retry: () => void query.refetch(),
    previous: covered.filter((d) => d.day < day).pop()?.day,
    next: covered.find((d) => d.day > day)?.day,
  };
}

/** Step to the neighbouring recorded day, or open the calendar from the day itself. */
export function RecallDayStepper(props: RecallDayStepperProps) {
  const { day, onChange } = props;
  const [open, setOpen] = useState(false);
  const recorded = useRecordedDays(props);
  const { previous, next } = recorded;
  return (
    <div className="flex min-w-0 items-center gap-1 max-sm:w-full">
      <Button
        variant="ghost"
        size="icon"
        onClick={() => previous && onChange(previous)}
        disabled={!previous}
        aria-label="Earlier recorded day"
        title={previous ? shortDayLabel(previous) : undefined}
      >
        <ChevronLeft />
      </Button>
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger
          render={
            <Button
              variant="outline"
              className="min-w-0 max-sm:flex-1"
              aria-label={`Day: ${shortDayLabel(day)}. Choose another day`}
            />
          }
        >
          <CalendarDays className="text-muted-foreground" />
          <span className="truncate">{shortDayLabel(day)}</span>
        </PopoverTrigger>
        <PopoverContent align="start" className="w-72 p-3">
          <MonthCalendar
            day={day}
            today={recorded.today}
            covered={recorded.covered}
            onChange={(value) => {
              onChange(value);
              setOpen(false);
            }}
          />
          {recorded.failed ? (
            <p role="alert" className="flex items-center justify-between gap-2 text-sm">
              Couldn’t load recorded days
              <Button variant="ghost" size="sm" onClick={recorded.retry}>
                Retry
              </Button>
            </p>
          ) : null}
        </PopoverContent>
      </Popover>
      <Button
        variant="ghost"
        size="icon"
        onClick={() => next && onChange(next)}
        disabled={!next}
        aria-label="Later recorded day"
        title={next ? shortDayLabel(next) : undefined}
      >
        <ChevronRight />
      </Button>
    </div>
  );
}

/** The dates of a month's calendar grid, padded with nulls to start on a Monday. */
function monthCells(month: string): (string | null)[] {
  const first = `${month}-01`;
  const lead = (new Date(`${first}T12:00:00Z`).getUTCDay() + 6) % 7;
  const cells: (string | null)[] = Array.from({ length: lead }, () => null);
  for (let date = first; date.startsWith(month); date = addCalendarDays(date, 1)) cells.push(date);
  return cells;
}

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/** A month at a time; recorded days are filled, stronger the more was captured. */
function MonthCalendar({
  day,
  today,
  covered,
  onChange,
}: {
  day: string;
  today: string;
  covered: HistoryDay[];
  onChange: (day: string) => void;
}) {
  const note = useRecallEvidenceNote();
  const [month, setMonth] = useState(() => day.slice(0, 7));
  const byDay = useMemo(() => new Map(covered.map((d) => [d.day, d.frame_count])), [covered]);
  const most = Math.max(1, ...covered.map((d) => d.frame_count));
  const cells = monthCells(month);
  const firstMonth = covered[0]?.day.slice(0, 7) ?? month;
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between">
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Previous month"
          disabled={month <= firstMonth}
          onClick={() => setMonth(addCalendarDays(`${month}-01`, -1).slice(0, 7))}
        >
          <ChevronLeft />
        </Button>
        <span className="text-sm font-medium">
          {parseDayLocal(`${month}-01`).toLocaleDateString([], { month: "long", year: "numeric" })}
        </span>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Next month"
          disabled={month >= today.slice(0, 7)}
          onClick={() => setMonth(addCalendarDays(`${month}-28`, 7).slice(0, 7))}
        >
          <ChevronRight />
        </Button>
      </div>
      <div className="grid grid-cols-7 gap-1 text-center">
        {WEEKDAYS.map((name) => (
          <span key={name} aria-hidden="true" className="text-xs text-muted-foreground">
            {name.slice(0, 2)}
          </span>
        ))}
        {cells.map((date, i) => {
          if (!date) return <span key={`pad-${WEEKDAYS[i]}`} />;
          const count = byDay.get(date) ?? 0;
          return (
            <button
              key={date}
              type="button"
              disabled={date > today}
              aria-pressed={date === day}
              aria-label={`${shortDayLabel(date)}, ${count ? `${count} captures` : "nothing recorded"}`}
              onClick={() => onChange(date)}
              className={cn(
                "h-8 cursor-pointer rounded-md text-sm tabular-nums outline-none transition-colors hover:ring-1 hover:ring-ring focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-30",
                !count && "text-muted-foreground",
                date === day && "ring-2 ring-foreground",
              )}
              style={
                count
                  ? {
                      background: `color-mix(in oklab, var(--primary) ${Math.round(18 + (count / most) * 42)}%, transparent)`,
                    }
                  : undefined
              }
            >
              {Number(date.slice(8))}
            </button>
          );
        })}
      </div>
      {note ? <p className="text-xs text-muted-foreground">{note}</p> : null}
    </div>
  );
}
