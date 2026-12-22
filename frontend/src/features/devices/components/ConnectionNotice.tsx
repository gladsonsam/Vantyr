import type { ReactNode } from "react";
import { ActionNotice } from "@/components/common/ActionNotice";
import type { ConnectionSummary } from "@/features/devices/lib/deviceModel";
import { TimeAgo } from "@/features/network/components/TimeAgo";

/** Speaks up only when a connection has gone quiet; while it works, the page itself shows it. */
export function ConnectionNotice({
  connection,
  title,
  action,
}: {
  connection: ConnectionSummary;
  title: string;
  action?: ReactNode;
}) {
  if (connection.state !== "stale") return null;
  return (
    <ActionNotice tone="warning" title={title} action={action}>
      {connection.lastSeenAt ? (
        <>
          Last seen <TimeAgo iso={connection.lastSeenAt} />
        </>
      ) : null}
    </ActionNotice>
  );
}
