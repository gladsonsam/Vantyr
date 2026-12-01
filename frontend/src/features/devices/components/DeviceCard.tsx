import { RemoveDevice } from "./RemoveDevice";
import { Link, useNavigate } from "react-router-dom";
import { ArrowDown, ArrowUp, ChevronRight } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { ResourceCard } from "@/components/common/data-table/ResourceCard";
import { ServiceIcon } from "./ServiceIcon";
import { cn } from "@/lib/utils";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { devicePresentation } from "@/features/devices/lib/deviceIcons";
import { connectedCount, type DeviceRow } from "@/features/devices/lib/deviceModel";
import { deviceLastSeen } from "../lib/devicePriority";

function formatBytes(bytes: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `${value >= 100 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

/**
 * A device that reaches Vantyr without an agent: a compact card that says what it is, whose it is,
 * whether it is on the network now, and any traffic the router actually reported. Cards with nothing
 * more to say stay one header tall, so a long list of cameras and smart plugs stays scannable.
 */
export function DeviceCard({ row }: { row: DeviceRow }) {
  const navigate = useNavigate();
  const presentation = devicePresentation(row.type, row.label);
  const Icon = presentation.icon;
  const online = connectedCount(row) > 0;
  const router = row.router;
  const lastSeen = deviceLastSeen(row);
  const people = row.people.map((p) => p.person.display_name).join(", ");
  const down = router?.downloadedBytes ?? null;
  const up = router?.uploadedBytes ?? null;
  const hasTraffic = (down ?? 0) > 0 || (up ?? 0) > 0;
  const apps = (router?.topApplications ?? []).slice(0, 3);
  const href = `/devices/${row.key}`;

  return (
    <ResourceCard
      onClick={() => navigate(href)}
      icon={<DeviceIdentityIcon online={online} presentation={presentation} Icon={Icon} />}
      title={
        <>
          <div
            className={cn("truncate text-[15px] font-semibold", !online && "text-muted-foreground")}
          >
            {row.label}
          </div>
          {people && <div className="mt-0.5 truncate text-xs text-muted-foreground">{people}</div>}
        </>
      }
      actions={
        <>
          <RemoveDevice device={row} compact />
          <Button
            variant="ghost"
            size="icon-sm"
            className="text-muted-foreground hover:text-foreground"
            nativeButton={false}
            render={<Link to={href} />}
            aria-label={`View ${row.label}`}
          >
            <ChevronRight />
          </Button>
        </>
      }
      context={
        !online ? (
          <span>
            {lastSeen ? (
              <>
                Seen <TimeAgo iso={lastSeen} />
              </>
            ) : (
              "Not seen yet"
            )}
          </span>
        ) : undefined
      }
      fields={
        hasTraffic || apps.length > 0 ? (
          <DeviceTraffic hasTraffic={hasTraffic} down={down} up={up} apps={apps} />
        ) : undefined
      }
    />
  );
}

function DeviceTraffic({
  hasTraffic,
  down,
  up,
  apps,
}: {
  hasTraffic: boolean;
  down: number | null;
  up: number | null;
  apps: string[];
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 py-3 text-xs">
      {hasTraffic && (
        <div
          className="flex items-center gap-3 tabular-nums"
          aria-label="Traffic in the last 24 hours"
        >
          <span className="inline-flex items-center gap-1" title="Downloaded in the last 24 hours">
            <ArrowDown className="size-3.5 text-info" aria-hidden="true" />
            <span className="sr-only">Downloaded </span>
            {down === null ? "—" : formatBytes(down)}
          </span>
          <span className="inline-flex items-center gap-1" title="Uploaded in the last 24 hours">
            <ArrowUp className="size-3.5 text-violet-400" aria-hidden="true" />
            <span className="sr-only">Uploaded </span>
            {up === null ? "—" : formatBytes(up)}
          </span>
        </div>
      )}
      {apps.length > 0 && (
        <div className="flex items-center gap-3" aria-label="Top applications in the last 24 hours">
          {apps.map((app) => (
            <span key={app} title={app} className="inline-flex size-5 items-center justify-center">
              <ServiceIcon name={app} className="size-4" />
              <span className="sr-only">{app}</span>
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

function DeviceIdentityIcon({
  online,
  presentation,
  Icon,
}: {
  online: boolean;
  presentation: { icon: import("lucide-react").LucideIcon; label: string };
  Icon: import("lucide-react").LucideIcon;
}) {
  return (
    <div
      className={cn(
        "flex size-10 shrink-0 items-center justify-center rounded-xl bg-muted/60 text-muted-foreground",
        !online && "opacity-60",
      )}
      title={`${presentation.label}: ${online ? "Online" : "Offline"}`}
      aria-label={`${presentation.label}: ${online ? "Online" : "Offline"}`}
    >
      <Icon size={19} />
    </div>
  );
}
