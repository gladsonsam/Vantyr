import { Link } from "react-router-dom";
import { ChevronRight, Network, Server } from "lucide-react";
import type { GatewayStatus } from "@/api/queries/network";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn } from "@/lib/utils";
import { GATEWAY_KIND_LABEL, gatewayState } from "./gatewayStatusLib";

function GatewayRow({ status }: { status: GatewayStatus }) {
  const { gateway } = status;
  const state = gatewayState(status);
  const Icon = gateway.kind === "dns" ? Server : Network;
  return (
    <li>
      <Link
        to={`/network/gateways/${gateway.id}`}
        className="block px-5 py-3.5 text-sm outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
      >
        <span className="grid grid-cols-[minmax(0,1fr)_auto_1rem] items-center gap-x-4 sm:grid-cols-[minmax(0,1fr)_6rem_8rem_6rem_1rem]">
          <span className="flex min-w-0 items-center gap-3">
            <Icon className={cn("size-4 shrink-0", state.tone)} aria-hidden="true" />
            <span className="truncate font-medium">{gateway.label}</span>
          </span>
          <span className="hidden text-muted-foreground sm:block">
            {GATEWAY_KIND_LABEL[gateway.kind]}
          </span>
          <span className={cn("font-medium", state.tone)}>{state.label}</span>
          <span className="hidden text-right text-muted-foreground sm:block">
            {gateway.last_seen_at ? <TimeAgo iso={gateway.last_seen_at} /> : null}
          </span>
          <ChevronRight className="size-4 text-muted-foreground" aria-hidden="true" />
        </span>
        {state.problem ? (
          <span className="mt-1 block pl-7 text-[0.8125rem] text-destructive">{state.problem}</span>
        ) : null}
      </Link>
    </li>
  );
}

/** One line per gateway: name, kind, how it is doing, last seen. Everything else is on its page. */
export function GatewayList({ statuses }: { statuses: GatewayStatus[] }) {
  return (
    <ul className="divide-y divide-border/50">
      {statuses.map((status) => (
        <GatewayRow key={status.gateway.id} status={status} />
      ))}
    </ul>
  );
}
