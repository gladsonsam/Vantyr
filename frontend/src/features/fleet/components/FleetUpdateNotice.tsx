import type { ReactNode } from "react";
import { ArrowUpCircle, CircleAlert, RotateCcw } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { cn } from "@/lib/utils";
import { normalizeVersion } from "@/features/fleet/lib/fleetUtils";
import type { FleetRow } from "@/features/fleet/types";

function names(rows: FleetRow[]) {
  const shown = rows.slice(0, 3).map((row) => row.displayName);
  if (rows.length > 3) shown.push(`${rows.length - 3} more`);
  return shown.length > 1
    ? `${shown.slice(0, -1).join(", ")} and ${shown[shown.length - 1]}`
    : shown[0];
}

/**
 * Agents that can be updated right now, with the button that does it. Devices that are off are left to
 * their own card, because there is nothing to press for them here.
 */
export function FleetUpdateNotice({
  rows,
  latest,
  onUpdate,
}: {
  rows: FleetRow[];
  latest: string | null | undefined;
  onUpdate: (rows: FleetRow[]) => void;
}) {
  const failed = rows.filter((row) => row.update === "failed");
  const available = rows.filter((row) => row.update === "available");
  const updating = rows.filter((row) => row.update === "updating");
  const version = `v${normalizeVersion(latest)}`;
  if (failed.length + available.length + updating.length === 0) return null;
  return (
    <div className="divide-y divide-border/50 rounded-xl border border-border/80 bg-card/55">
      {failed.length > 0 && (
        <UpdateRow
          icon={<CircleAlert />}
          tone="bg-destructive/15 text-destructive"
          title={`${names(failed)} didn’t update`}
          detail={
            failed.find((row) => row.updateError)?.updateError ??
            `Still on v${normalizeVersion(failed[0].version)} after 5 minutes`
          }
          action={
            <Button variant="outline" size="sm" onClick={() => onUpdate(failed)}>
              <RotateCcw /> Try again
            </Button>
          }
        />
      )}
      {available.length > 0 && (
        <UpdateRow
          icon={<ArrowUpCircle />}
          tone="bg-warning/15 text-warning"
          title={
            available.length === 1
              ? `Update available for ${available[0].displayName}`
              : `Update available for ${available.length} devices`
          }
          detail={
            available.length === 1
              ? `v${normalizeVersion(available[0].version)} to ${version}`
              : `${names(available)}, to ${version}`
          }
          action={
            <Button size="sm" onClick={() => onUpdate(available)}>
              <ArrowUpCircle /> {available.length === 1 ? "Update" : "Update all"}
            </Button>
          }
        />
      )}
      {updating.length > 0 && (
        <UpdateRow
          icon={<Spinner aria-hidden="true" />}
          tone="bg-muted text-muted-foreground"
          title={`Updating ${names(updating)}`}
          detail={`${updating.length === 1 ? "It goes" : "They go"} offline for a moment`}
        />
      )}
    </div>
  );
}

/** Laid out like a device waiting for approval, so everything that needs an answer reads the same. */
function UpdateRow({
  icon,
  tone,
  title,
  detail,
  action,
}: {
  icon: ReactNode;
  tone: string;
  title: string;
  detail: string;
  action?: ReactNode;
}) {
  return (
    <div role="status" className="flex flex-wrap items-center gap-x-4 gap-y-2.5 px-4 py-3 sm:px-5">
      <span
        className={cn(
          "flex size-8 shrink-0 items-center justify-center rounded-md [&_svg]:size-4",
          tone,
        )}
        aria-hidden="true"
      >
        {icon}
      </span>
      <div className="min-w-0 flex-1 basis-48 text-sm">
        <div className="font-medium break-words">{title}</div>
        <div className="text-xs break-words text-muted-foreground">{detail}</div>
      </div>
      {action}
    </div>
  );
}
