import { useMemo, useState } from "react";
import { Bell, ChevronRight, Globe, Keyboard, type LucideIcon } from "lucide-react";
import { cn } from "@/lib/utils";
import type { ActivityUrlState } from "./activityUrl";
import { appNameOf, mainTitle } from "./activityBlocks";
import { AppMark } from "./AppMark";
import { MergedActivityRowView } from "./MergedActivityRowView";
import { type Session, formatDuration } from "./sessionAggregator";
import {
  buildMergedActivityTimeline,
  fmtTime,
  formatTimeRange,
  type MergedActivityRow,
} from "./sessionTimeline";

const KEYSTROKE_PREVIEW = 3;

interface SessionRowProps {
  session: Session;
  highlighted: boolean;
  focused: boolean;
  onOpenScreenshot: (eventId: number) => void;
  agentId?: string;
  onActivityDeepLink?: (state: ActivityUrlState) => void;
  showUser?: boolean;
}

function MetaCount({
  icon: Icon,
  count,
  label,
  className,
}: {
  icon: LucideIcon;
  count: number;
  label: string;
  className?: string;
}) {
  if (count === 0) return null;
  return (
    <span
      title={label}
      className={cn(
        "inline-flex items-center gap-1 text-xs text-muted-foreground tabular-nums",
        className,
      )}
    >
      <Icon className="size-3.5" aria-hidden="true" />
      <span className="sr-only">{label}: </span>
      {count}
    </span>
  );
}

function typedPreview(session: Session): string {
  return session.keystrokes
    .map((k) => k.keys)
    .join(" ")
    .replace(/\s+/g, " ")
    .trim();
}

/** When, which app, what in it, and for how long: one line that reads left to right. */
function SessionHeading({
  session,
  showUser,
  open,
  canExpand,
  onToggle,
}: Pick<SessionRowProps, "session" | "showUser"> & {
  open: boolean;
  canExpand: boolean;
  onToggle: () => void;
}) {
  const name = appNameOf(session);
  const title = useMemo(() => mainTitle(session), [session]);
  return (
    <button
      type="button"
      disabled={!canExpand}
      aria-expanded={canExpand ? open : undefined}
      onClick={onToggle}
      className="flex w-full items-center gap-3 px-4 py-3 text-left sm:gap-4 sm:px-5 outline-none enabled:cursor-pointer enabled:hover:bg-muted/30 focus-visible:bg-muted/40"
    >
      <span className="w-13 shrink-0 text-xs whitespace-nowrap text-muted-foreground tabular-nums sm:w-16">
        {fmtTime(session.startTime)}
      </span>
      <AppMark agentId={session.agentId} exeName={session.appName} name={name} />
      <span className="flex min-w-0 flex-1 flex-col gap-x-4 sm:flex-row sm:items-baseline">
        <span className="shrink-0 truncate text-sm font-medium sm:w-44">{name}</span>
        <span className="min-w-0 truncate text-sm text-muted-foreground" title={title || undefined}>
          {title || typedPreview(session)}
        </span>
      </span>
      <span className="hidden shrink-0 items-center gap-3 sm:flex">
        {showUser && session.user ? (
          <span className="text-xs text-muted-foreground">{session.user}</span>
        ) : null}
        <MetaCount icon={Keyboard} count={session.keystrokeCount} label="Keys typed" />
        <MetaCount icon={Globe} count={session.urls.length} label="Pages" />
      </span>
      <MetaCount
        icon={Bell}
        count={session.alertEvents?.length ?? 0}
        label="Alerts"
        className="shrink-0 text-destructive"
      />
      <span className="shrink-0 text-right text-sm tabular-nums sm:w-14">
        {session.duration > 0 ? formatDuration(session.duration) : ""}
      </span>
      <ChevronRight
        className={cn(
          "size-4 shrink-0 text-muted-foreground/60 transition-transform",
          open && "rotate-90",
          !canExpand && "invisible",
        )}
        aria-hidden="true"
      />
    </button>
  );
}

function mergedRowKey(row: MergedActivityRow): string {
  switch (row.kind) {
    case "window":
      return `window-${row.window.id}-${row.time}`;
    case "url":
      return `url-${row.url.id}`;
    case "page":
      return `page-${row.window.id}-${row.url.id}`;
    case "alert":
      return `alert-${row.alert.id}`;
  }
}

function TypedText({ session }: { session: Session }) {
  const [showAll, setShowAll] = useState(false);
  const visible = showAll ? session.keystrokes : session.keystrokes.slice(0, KEYSTROKE_PREVIEW);
  const hidden = session.keystrokes.length - KEYSTROKE_PREVIEW;
  return (
    <div className="space-y-2">
      {visible.map((batch) => (
        <div key={batch.id} className="flex gap-3 text-sm">
          <Keyboard className="mt-0.5 size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
          <span className="sr-only">Typed: </span>
          <p className="min-w-0 whitespace-pre-wrap [overflow-wrap:anywhere]">
            {batch.keys.slice(0, 400)}
            {batch.keys.length > 400 ? "…" : ""}
          </p>
        </div>
      ))}
      {hidden > 0 ? (
        <button
          type="button"
          className="ml-7 cursor-pointer text-xs text-muted-foreground hover:text-foreground"
          onClick={() => setShowAll((value) => !value)}
        >
          {showAll ? "Show less" : `Show ${hidden} more`}
        </button>
      ) : null}
    </div>
  );
}

/** One stretch in an app; opens to the windows, pages, typing and alerts inside it. */
export function SessionRow({
  session,
  highlighted,
  focused,
  onOpenScreenshot,
  agentId,
  onActivityDeepLink,
  showUser = true,
}: SessionRowProps) {
  const [open, setOpen] = useState(false);
  const forceOpen = focused || highlighted;
  const [prevForceOpen, setPrevForceOpen] = useState(false);
  if (forceOpen !== prevForceOpen) {
    setPrevForceOpen(forceOpen);
    if (forceOpen) setOpen(true);
  }
  const timeline = useMemo(() => buildMergedActivityTimeline(session), [session]);
  const canExpand = timeline.length > 0 || session.hasKeystrokes;
  return (
    <div
      id={`vtl-s-${session.id}`}
      className={cn(
        "transition-colors",
        open && "bg-muted/20",
        forceOpen && "bg-muted/40",
        highlighted && "animate-[vtl-highlight-pulse_1.8s_ease_2]",
      )}
    >
      <SessionHeading
        session={session}
        showUser={showUser}
        open={open}
        canExpand={canExpand}
        onToggle={() => setOpen((value) => !value)}
      />
      {open ? (
        <div className="space-y-4 px-5 pb-5 sm:pl-[9.25rem]">
          {session.duration >= 60 ? (
            <p className="text-xs text-muted-foreground tabular-nums">
              {formatTimeRange(session.startTime, session.endTime)}
            </p>
          ) : null}
          {session.hasKeystrokes ? <TypedText session={session} /> : null}
          {timeline.length > 0 ? (
            <div className="space-y-2.5">
              {timeline.map((row) => (
                <MergedActivityRowView
                  key={mergedRowKey(row)}
                  row={row}
                  onOpenScreenshot={onOpenScreenshot}
                  agentId={agentId}
                  onActivityDeepLink={onActivityDeepLink}
                />
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
