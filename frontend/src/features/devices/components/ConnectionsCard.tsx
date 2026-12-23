import { Link } from "react-router-dom";
import { ChevronRight } from "lucide-react";
import { SectionCard } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { NetworkConnectionKind } from "@/api/types";
import { useNow } from "@/features/network/lib/useNow";
import { cn } from "@/lib/utils";
import { dnsSilent, type DeviceRow } from "../lib/deviceModel";
import { CONNECTION_LABEL } from "../lib/identity";
import { ConnectionStatus } from "./ConnectionStatus";
import { RunCheck } from "./RunCheck";

/** The ways this device reaches Vantyr, one line each, opening the page about it. */
export function ConnectionsCard({
  device,
  base,
  kinds,
}: {
  device: DeviceRow;
  base: string;
  kinds: readonly NetworkConnectionKind[];
}) {
  return (
    <SectionCard rows title="Connections">
      {kinds.map((kind) => {
        const connection = device.connections[kind];
        return (
          <div
            key={kind}
            className="relative flex items-center gap-4 px-5 py-3 text-sm hover:bg-muted/30"
          >
            <Link
              to={`${base}/${kind}`}
              className="w-20 font-medium outline-none after:absolute after:inset-0 focus-visible:after:ring-2 focus-visible:after:ring-ring focus-visible:after:ring-inset"
            >
              {CONNECTION_LABEL[kind]}
            </Link>
            <div className="flex-1">
              {kind === "dns" ? (
                <LastLookup device={device} />
              ) : (
                <ConnectionStatus kind={kind} state={connection.state} />
              )}
            </div>
            {device.deviceId && kind !== "agent" ? (
              <div className="relative z-10">
                <RunCheck deviceId={device.deviceId} kind={kind} />
              </div>
            ) : null}
            {kind === "dns" ? null : (
              <span className="w-20 text-right text-muted-foreground tabular-nums">
                <TimeAgo iso={connection.lastSeenAt} />
              </span>
            )}
            <ChevronRight className="size-4 text-muted-foreground/60" aria-hidden="true" />
          </div>
        );
      })}
    </SectionCard>
  );
}

/** When it last looked something up. How long ago is normal depends on who is using it, so no verdict. */
function LastLookup({ device }: { device: DeviceRow }) {
  const silent = dnsSilent(device, useNow());
  const at = device.connections.dns.lastSeenAt;
  return (
    <span className={cn("text-sm", silent ? "font-medium text-warning" : "text-muted-foreground")}>
      {at ? (
        <>
          Last lookup <TimeAgo iso={at} />
        </>
      ) : (
        "No lookups yet"
      )}
    </span>
  );
}
