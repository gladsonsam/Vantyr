import type { ReactNode } from "react";
import { Power } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { ResourceCard } from "@/components/common/data-table/ResourceCard";
import { AgentUpdateAction } from "@/features/agent-update/AgentUpdateAction";
import { formatLastSeen, hasValue } from "@/features/fleet/lib/fleetUtils";
import type { FleetRow } from "@/features/fleet/types";
import { cn } from "@/lib/utils";
import { AgentActionsMenu, type AgentActionHandlers } from "./AgentActionsMenu";
import { DeviceScreen } from "./DeviceScreen";
import { FavoriteToggle } from "./FavoriteToggle";
import { DeviceIcon, OsMark, StatusText } from "./FleetStatus";
import { InternetBlockMark } from "./PolicyBadges";

/**
 * A device as a picture of its screen with one line under it. Address, uptime and version are on
 * the device's own page and in the list view.
 */
export function FleetDeviceCard({
  row,
  handlers,
  favorite,
  onToggleFavorite,
  selection,
}: {
  row: FleetRow;
  handlers: AgentActionHandlers;
  favorite: boolean;
  onToggleFavorite?: (id: string) => void;
  selection?: { checked: boolean; any: boolean; disabled?: boolean; toggle: (id: string) => void };
}) {
  return (
    <ResourceCard
      data-device={row.id}
      selected={selection?.checked}
      className="group/card border-border/80 bg-card/55 hover:bg-card/80"
      onClick={() => handlers.onOpen(row)}
      media={
        <>
          <DeviceScreen row={row} canView={handlers.canOperate} />
          {selection ? (
            <PictureControl className="left-2.5 size-8" shown={selection.any}>
              <Checkbox
                aria-label={`Select ${row.displayName}`}
                checked={selection.checked}
                disabled={selection.disabled}
                onCheckedChange={() => selection.toggle(row.id)}
              />
            </PictureControl>
          ) : null}
          <PictureControl className="right-2.5" shown={favorite}>
            <FavoriteToggle
              name={row.displayName}
              favorite={favorite}
              disabled={!onToggleFavorite}
              onToggle={() => onToggleFavorite?.(row.id)}
            />
          </PictureControl>
        </>
      }
      icon={<DeviceIcon row={row} showStatus />}
      title={
        <>
          <div className="flex items-center gap-2">
            <span
              data-shared="name"
              className={cn(
                "truncate text-[15px] font-semibold",
                !row.online && "text-muted-foreground",
              )}
            >
              {row.displayName}
            </span>
            <OsMark row={row} />
            <InternetBlockMark row={row} />
          </div>
          <CardSubtitle row={row} />
        </>
      }
      actions={
        <div className="flex items-center gap-0.5">
          <AgentUpdateAction
            state={row.update}
            name={row.displayName}
            // Updating is one press in the notice above the devices, so the card only marks it.
            canOperate={handlers.canOperate && row.update === "manual"}
            onUpdate={() => handlers.onUpdate(row)}
          />
          <WakeButton row={row} handlers={handlers} />
          <AgentActionsMenu row={row} handlers={handlers} />
        </div>
      }
    />
  );
}

/** Who is on it, unless being away or switched off matters more. */
function CardSubtitle({ row }: { row: FleetRow }) {
  return (
    <div className="mt-0.5 flex min-w-0 gap-2 text-xs text-muted-foreground">
      {row.online ? (
        <>
          {row.status === "afk" ? <StatusText row={row} className="shrink-0" /> : null}
          <span className="truncate">{hasValue(row.user) ? row.user : "Nobody signed in"}</span>
        </>
      ) : (
        <span className="truncate">
          {row.last_seen ? `Offline, seen ${formatLastSeen(row.last_seen)}` : "Offline"}
        </span>
      )}
    </div>
  );
}

/** The picture already opens a running device, so only one that is off needs a button. */
function WakeButton({ row, handlers }: { row: FleetRow; handlers: AgentActionHandlers }) {
  if (row.online || !handlers.canOperate) return null;
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      aria-label={`Wake ${row.displayName}`}
      title="Wake"
      onClick={() => handlers.onPower(row, "wake")}
    >
      <Power />
    </Button>
  );
}

/** A control over the picture: out of the way until the card is hovered, always there on touch. */
function PictureControl({
  shown,
  className,
  children,
}: {
  shown: boolean;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div
      data-card-actions
      className={cn(
        "absolute top-2.5 flex items-center justify-center rounded-lg bg-background/75 transition-opacity",
        !shown &&
          "opacity-0 group-hover/card:opacity-100 focus-within:opacity-100 pointer-coarse:opacity-100",
        className,
      )}
    >
      {children}
    </div>
  );
}
