import { AppWindow } from "lucide-react";
import { AppIcon } from "@/components/common/AppIcon";
import { AGENT_ICON_MAP, isAgentIconKey } from "@/features/fleet/lib/agentIcons";
import { formatLastSeen, hasValue } from "@/features/fleet/lib/fleetUtils";
import { windowParts } from "@/features/fleet/lib/windowParts";
import type { FleetRow } from "@/features/fleet/types";
import { DeviceStill } from "@/features/devices/components/DeviceStill";
import {
  isOldPicture,
  useDevicePicture,
  type DevicePicture,
} from "@/features/devices/lib/devicePicture";
import { useNow } from "@/features/network/lib/useNow";

/**
 * What is on the device: its newest Recall picture with the app in front named over it. Recall
 * already has these, so a page of cards never starts a live capture. An old picture says when it was
 * taken; without any, the app's own icon takes its place.
 */
export function DeviceScreen({ row, canView }: { row: FleetRow; canView: boolean }) {
  const running = row.online && (hasValue(row.lastWindow) || hasValue(row.liveStatus?.app));
  const key = row.icon && isAgentIconKey(row.icon) ? row.icon : "monitor";
  const picture = useDevicePicture(row.id, { online: row.online, canView });
  const Device = AGENT_ICON_MAP[key].Icon;

  return (
    <div data-shared="screen" className="relative aspect-video w-full overflow-hidden bg-muted/40">
      <div className="absolute inset-0 flex items-center justify-center text-muted-foreground/40">
        {running ? (
          <AppIcon
            agentId={row.id}
            exeName={row.liveStatus?.app}
            size={48}
            fallback={<AppWindow className="size-12" />}
          />
        ) : (
          <Device size={48} />
        )}
      </div>
      {picture ? (
        <DeviceStill
          picture={picture}
          name={row.displayName}
          dimmed={!row.online}
          className="object-cover object-top group-hover/card:scale-[1.03]"
        />
      ) : null}
      {row.online ? <Caption row={row} running={running} picture={picture} /> : null}
    </div>
  );
}

/** The app in front, and when the picture was taken once it is old. */
function Caption({
  row,
  running,
  picture,
}: {
  row: FleetRow;
  running: boolean;
  picture: DevicePicture | null;
}) {
  const now = useNow();
  const { app, title } = windowParts(row);
  const takenAt =
    picture && isOldPicture(picture, now)
      ? formatLastSeen(new Date(picture.at).toISOString())
      : null;
  if (!running && !takenAt) return null;
  return (
    <div className="absolute inset-x-0 bottom-0 flex items-center gap-2 bg-linear-to-t from-black/85 to-transparent px-3 pt-8 pb-2.5 text-white">
      {running ? (
        <span
          title={hasValue(title) ? title : undefined}
          className="flex min-w-0 items-center gap-2"
        >
          <AppIcon agentId={row.id} exeName={row.liveStatus?.app} size={16} />
          <span className="truncate text-[13px] font-medium">{app}</span>
        </span>
      ) : null}
      {takenAt ? (
        <span title={`Picture taken ${takenAt}`} className="ml-auto shrink-0 text-xs text-white/75">
          {takenAt}
        </span>
      ) : null}
    </div>
  );
}
