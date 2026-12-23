import { useCallback, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { EllipsisVertical, Link2, Trash2, UsersRound } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { ruleKeys, ruleQueries } from "@/api/queries/rules";
import { useAgents } from "@/app/providers/useAgents";
import { notify } from "@/app/providers/notifications";
import { useSession } from "@/app/providers/useSession";
import {
  AgentDetailActions,
  AgentInternetAction,
} from "@/features/agent-detail/components/AgentDetailActions";
import { useWake } from "@/features/devices/wake/useWake";
import { capabilityAvailable } from "@/features/agent-detail/lib/agentCapabilities";
import type { AgentAction } from "@/features/agent-detail/lib/agentStatus";
import { useResolvedAgentInfo } from "@/features/agent-detail/useResolvedAgentInfo";
import { useInternetBlocker } from "@/features/remote/hooks/useInternetBlocker";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";
import { agentName } from "@/features/devices/lib/deviceName";
import {
  useCanAssignPeople,
  useCanMergeDevices,
  useCanRemoveDevice,
} from "@/features/devices/hooks/useDeviceCapabilities";
import { DevicePeopleDialog } from "./DevicePeople";
import { MergeDevicesDialog } from "./MergeDevices";
import { RemoveDeviceDialog } from "./RemoveDevice";

type Dialogs = "people" | "merge" | "remove" | null;

/**
 * What you can do to the device from any of its pages: the internet switch, Power (or Wake on LAN)
 * and a ⋯ menu for the rest. The tools themselves are in the sidebar. A device without an agent only
 * gets the ⋯ menu (people, merge, remove).
 */
export function DeviceHeaderActions({ device, rows }: { device: DeviceRow; rows: DeviceRow[] }) {
  const base = `/devices/${device.key}`;
  const [dialog, setDialog] = useState<Dialogs>(null);
  const agentId = device.agentId;
  return (
    <div className="flex flex-wrap items-center gap-2">
      {agentId ? <AgentActions agentId={agentId} base={base} /> : null}
      <DeviceMenu device={device} onOpen={setDialog} />
      {dialog === "people" ? (
        <DevicePeopleDialog device={device} open onOpenChange={() => setDialog(null)} />
      ) : null}
      {dialog === "merge" ? (
        <MergeDevicesDialog device={device} rows={rows} open onOpenChange={() => setDialog(null)} />
      ) : null}
      {dialog === "remove" ? (
        <RemoveDeviceDialog device={device} open onOpenChange={() => setDialog(null)} />
      ) : null}
    </div>
  );
}

/** The ⋯ menu; absent for someone who can do none of it. */
function DeviceMenu({ device, onOpen }: { device: DeviceRow; onOpen: (dialog: Dialogs) => void }) {
  const canAssign = useCanAssignPeople(device);
  const canMerge = useCanMergeDevices(device);
  const canRemove = useCanRemoveDevice(device);
  if (!canAssign && !canMerge && !canRemove) return null;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={<Button variant="ghost" size="icon" aria-label="More device actions" />}
      >
        <EllipsisVertical />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-56">
        {canAssign ? (
          <DropdownMenuItem onClick={() => onOpen("people")}>
            <UsersRound /> Assign people…
          </DropdownMenuItem>
        ) : null}
        {canMerge ? (
          <DropdownMenuItem onClick={() => onOpen("merge")}>
            <Link2 /> {device.members ? "Device connections…" : "Merge devices…"}
          </DropdownMenuItem>
        ) : null}
        {canRemove ? (
          <>
            {canAssign || canMerge ? <DropdownMenuSeparator /> : null}
            <DropdownMenuItem variant="destructive" onClick={() => onOpen("remove")}>
              <Trash2 /> Remove device…
            </DropdownMenuItem>
          </>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Internet and Power for the device's agent. */
function AgentActions({ agentId, base }: { agentId: string; base: string }) {
  const { user } = useSession();
  const { agents, agentInfo, send } = useAgents();
  const { wake, waking } = useWake();
  const agent = agents[agentId];
  const { resolvedInfo } = useResolvedAgentInfo(agentId, agentInfo[agentId] ?? null);
  const queryClient = useQueryClient();
  const role = user?.role ?? null;
  const [pendingAction, setPendingAction] = useState<AgentAction | null>(null);
  const [confirmAction, setConfirmAction] = useState<AgentAction | null>(null);
  const [confirmBlock, setConfirmBlock] = useState(false);

  const internet = useQuery(ruleQueries.internetBlocked(agentId));
  const blocker = useInternetBlocker(
    agentId,
    internet.data?.blocked ? internet.data.source : null,
    role === "admin",
  );
  const policy = useMutation({
    mutationFn: (blocked: boolean) => api.agentInternetBlockedPut(agentId, { blocked }),
    onSuccess: (result) => queryClient.setQueryData(ruleKeys.internetBlocked(agentId), result),
    onError: (e) => notify.error("Couldn’t change internet access", errorText(e)),
    onSettled: () => setConfirmBlock(false),
  });

  const name = agent ? agentName(agent, resolvedInfo) : "";
  const agentOnline = agent?.online ?? false;
  const runAction = useCallback(
    (action: AgentAction) => {
      // Backend: wake + all WS control commands are operator+ only.
      if (role === "viewer") {
        notify.error("You can only view devices", "Ask an operator or admin to do this.");
        return;
      }
      if (action === "wake-lan") {
        void wake({ id: agentId, name });
        return;
      }
      if (!agentOnline) {
        notify.warning(`Can’t reach ${name}`, "It has to be online for this.");
        return;
      }
      const settle = () =>
        setTimeout(() => setPendingAction((prev) => (prev === action ? null : prev)), 800);
      if (action === "request-info") {
        setPendingAction(action);
        send({
          type: "control",
          agent_id: agentId,
          cmd: { type: "RequestInfo" },
        });
        settle();
      } else if (action === "lock-host") {
        setPendingAction(action);
        send({ type: "control", agent_id: agentId, cmd: { type: "LockHost" } });
        notify.info(`Locking ${name}`);
        settle();
      } else if (action === "restart-host" || action === "shutdown-host") {
        setConfirmAction(action);
      }
    },
    [agentId, name, agentOnline, role, send, wake],
  );

  const confirmAndRun = () => {
    const action = confirmAction;
    setConfirmAction(null);
    if (!action) return;
    if (role === "viewer") {
      notify.error("You can only view devices", "Ask an operator or admin to do this.");
      return;
    }
    if (!agentOnline) {
      notify.warning(`Can’t reach ${name}`, "It has to be online for this.");
      return;
    }
    const restart = action === "restart-host";
    setPendingAction(action);
    send({
      type: "control",
      agent_id: agentId,
      cmd: { type: restart ? "RestartHost" : "ShutdownHost" },
    });
    notify.info(`${restart ? "Restarting" : "Shutting down"} ${name}`);
    setTimeout(() => setPendingAction((prev) => (prev === action ? null : prev)), 800);
  };

  if (!agent) return null;
  const isViewer = role === "viewer";
  return (
    <>
      <AgentInternetAction
        base={base}
        blocked={internet.data ? Boolean(internet.data.blocked) : null}
        blocker={blocker}
        canChange={role === "admin"}
        pending={policy.isPending}
        onRequestBlock={() => setConfirmBlock(true)}
        onAllow={() => policy.mutate(false)}
      />
      <AgentDetailActions
        agent={agent}
        isViewer={isViewer}
        systemControlAvailable={capabilityAvailable(resolvedInfo, "system_control")}
        pendingAction={waking.some(({ id }) => id === agentId) ? "wake-lan" : pendingAction}
        onAction={runAction}
      />

      <AlertDialog
        open={confirmAction === "restart-host" || confirmAction === "shutdown-host"}
        onOpenChange={(open) => {
          if (!open) setConfirmAction(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {confirmAction === "restart-host" ? `Restart ${name}?` : `Shut down ${name}?`}
            </AlertDialogTitle>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={confirmAndRun}>
              {confirmAction === "restart-host" ? "Restart" : "Shut down"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      <AlertDialog open={confirmBlock} onOpenChange={setConfirmBlock}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Block internet on {name}?</AlertDialogTitle>
            {agentOnline ? null : (
              <AlertDialogDescription>
                It’s offline, so this applies when it reconnects.
              </AlertDialogDescription>
            )}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={policy.isPending}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={policy.isPending}
              onClick={(event) => {
                event.preventDefault();
                policy.mutate(true);
              }}
            >
              {policy.isPending && <Spinner />} Block internet
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
