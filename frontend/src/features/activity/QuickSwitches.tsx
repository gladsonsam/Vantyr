import { useState, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import { cn } from "@/lib/utils";
import { AppMark } from "./AppMark";
import { appNameOf } from "./activityBlocks";
import type { Session } from "./sessionAggregator";
import { fmtTime } from "./sessionTimeline";

const MARKS = 5;

/** Windows someone only passed through, on one line that opens to list them. */
export function QuickSwitches({
  agentId,
  sessions,
  forceOpen,
  children,
}: {
  agentId: string | undefined;
  sessions: Session[];
  /** Something inside was asked for, so it cannot stay folded. */
  forceOpen: boolean;
  children: ReactNode;
}) {
  const [toggled, setToggled] = useState<boolean | null>(null);
  const open = toggled ?? forceOpen;
  const apps = [...new Map(sessions.map((s) => [s.appName.toLowerCase(), s])).values()];
  const names = apps.map(appNameOf);
  return (
    <div>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setToggled(!open)}
        className="flex w-full cursor-pointer items-center gap-3 px-4 py-2 text-left text-sm text-muted-foreground outline-none hover:bg-muted/30 focus-visible:bg-muted/40 sm:gap-4 sm:px-5"
      >
        <span className="w-13 shrink-0 text-xs whitespace-nowrap tabular-nums sm:w-16">
          {fmtTime(sessions[sessions.length - 1].startTime)}
        </span>
        <span className="flex min-w-0 flex-1 items-center gap-2" title={names.join(", ")}>
          <span className="flex min-w-6 shrink-0 justify-center gap-1 opacity-70">
            {apps.slice(0, MARKS).map((s) => (
              <AppMark
                key={s.appName}
                agentId={agentId}
                exeName={s.appName}
                name={appNameOf(s)}
                size={18}
              />
            ))}
          </span>
          <span className="truncate">
            {names.length === 1 ? names[0] : `Briefly in ${names.length} apps`}
          </span>
        </span>
        <ChevronRight
          className={cn("size-4 shrink-0 opacity-60 transition-transform", open && "rotate-90")}
          aria-hidden="true"
        />
      </button>
      {open ? (
        <div className="divide-y divide-border/50 border-t border-border/50 bg-muted/20">
          {children}
        </div>
      ) : null}
    </div>
  );
}
