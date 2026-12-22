import { Link } from "react-router-dom";
import { ChevronRight } from "lucide-react";
import { SectionCard } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { NetworkConnectionKind } from "@/api/types";
import type { DeviceRow } from "../lib/deviceModel";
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
            <ConnectionStatus state={connection.state} className="flex-1" />
            {device.deviceId && kind !== "agent" ? (
              <div className="relative z-10">
                <RunCheck deviceId={device.deviceId} kind={kind} />
              </div>
            ) : null}
            <span className="w-20 text-right text-muted-foreground tabular-nums">
              <TimeAgo iso={connection.lastSeenAt} />
            </span>
            <ChevronRight className="size-4 text-muted-foreground/60" aria-hidden="true" />
          </div>
        );
      })}
    </SectionCard>
  );
}
