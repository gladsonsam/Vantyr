import { Link } from "react-router-dom";
import { ChevronRight, Globe } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useEventsQuery } from "@/features/network/runtime/useRuntimeQueries";
import { ServiceIcon } from "./ServiceIcon";

/** The last few names this device asked for, with the blocked ones marked. */
export function DeviceDecisions({
  deviceId,
  limit,
  viewAllTo,
}: {
  deviceId: string;
  limit: number;
  viewAllTo?: string;
}) {
  const query = useEventsQuery({ deviceId, limit });
  if (query.data?.state !== "ready") return null;
  const { events } = query.data.data;
  return (
    <SectionCard
      rows
      title="Latest requests"
      action={
        viewAllTo ? (
          <Button
            variant="ghost"
            size="sm"
            className="-mr-2 text-muted-foreground"
            nativeButton={false}
            render={<Link to={viewAllTo} />}
          >
            View all
            <ChevronRight />
          </Button>
        ) : null
      }
    >
      {events.length === 0 ? <SectionEmpty>Nothing recorded yet</SectionEmpty> : null}
      {events.map((event) => (
        <div key={event.id} className="flex items-center gap-4 px-5 py-2.5 text-sm">
          <ServiceIcon name={event.subject} domain fallback={Globe} className="size-4 shrink-0" />
          <span className="min-w-0 flex-1 truncate" title={event.subject}>
            {event.subject}
          </span>
          {event.effect === "deny" ? (
            <span className="shrink-0 text-destructive">Blocked</span>
          ) : null}
          <span className="w-20 shrink-0 text-right text-muted-foreground tabular-nums">
            <TimeAgo iso={event.at} />
          </span>
        </div>
      ))}
    </SectionCard>
  );
}
