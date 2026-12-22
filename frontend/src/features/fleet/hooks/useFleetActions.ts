import { useCallback, useMemo } from "react";
import { notify } from "@/app/providers/notifications";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";

export type FleetControlCommand = "RestartHost" | "ShutdownHost" | "LockHost";

const SENT: Record<FleetControlCommand, string> = {
  RestartHost: "Restarting",
  ShutdownHost: "Shutting down",
  LockHost: "Locking",
};

/** Power and lock commands for one or more agents, each reported in a toast. */
export function useFleetActions() {
  const { user } = useSession();
  const { agents, send } = useAgents();
  const isViewer = user?.role === "viewer";

  const control = useCallback(
    (agentIds: string[], cmdType: FleetControlCommand) => {
      if (isViewer) {
        notify.error("You can only view devices", "Ask an operator or admin to do this.");
        return;
      }
      const online = agentIds.filter((id) => agents[id]?.online);
      const skipped = agentIds.length - online.length;
      const label = (ids: string[]) =>
        ids.length === 1 ? (agents[ids[0]]?.name ?? "the device") : `${ids.length} devices`;
      if (online.length === 0) {
        notify.warning(`Can’t reach ${label(agentIds)}`, "It has to be online for this.");
        return;
      }
      for (const id of online) send({ type: "control", agent_id: id, cmd: { type: cmdType } });
      notify.info(
        `${SENT[cmdType]} ${label(online)}`,
        skipped > 0 ? `${skipped} offline, so skipped.` : undefined,
      );
    },
    [agents, isViewer, send],
  );

  return useMemo(
    () => ({
      lock: (agentIds: string[]) => control(agentIds, "LockHost"),
      restart: (agentIds: string[]) => control(agentIds, "RestartHost"),
      shutdown: (agentIds: string[]) => control(agentIds, "ShutdownHost"),
    }),
    [control],
  );
}
