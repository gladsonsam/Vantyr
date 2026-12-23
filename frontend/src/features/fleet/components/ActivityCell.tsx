import { AppWindow } from "lucide-react";
import { AppIcon } from "@/components/common/AppIcon";
import { cn } from "@/lib/utils";
import { hasValue, lastReportedTooltip } from "@/features/fleet/lib/fleetUtils";
import { windowParts } from "@/features/fleet/lib/windowParts";
import type { FleetRow } from "@/features/fleet/types";

export function ActivityCell({ row, className }: { row: FleetRow; className?: string }) {
  const { app, title } = windowParts(row);
  const empty = !hasValue(row.lastWindow) && !hasValue(row.liveStatus?.app);
  return (
    <div
      title={lastReportedTooltip(row.windowReportedAt)}
      className={cn("flex min-w-0 items-center gap-2.5", className)}
    >
      <div className="flex size-7 shrink-0 items-center justify-center rounded-md bg-muted/50">
        <AppIcon
          agentId={row.id}
          exeName={row.liveStatus?.app}
          size={16}
          fallback={<AppWindow className="size-3.5 text-muted-foreground" />}
        />
      </div>
      <div className="min-w-0">
        {empty ? (
          <>
            <div className="truncate text-[13px] text-muted-foreground">
              {!row.online
                ? "No recent activity"
                : row.enrichmentStatus === "loading"
                  ? "Loading…"
                  : "Nothing open"}
            </div>
          </>
        ) : (
          <>
            <div
              className={cn(
                "truncate text-[13px] font-medium",
                !row.online && "text-muted-foreground",
              )}
            >
              {app}
            </div>
            <div className="truncate text-xs text-muted-foreground">
              {hasValue(title) ? title : "No window title"}
            </div>
          </>
        )}
      </div>
    </div>
  );
}
