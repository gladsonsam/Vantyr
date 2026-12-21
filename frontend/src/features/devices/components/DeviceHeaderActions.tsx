import { useCallback, useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  EllipsisVertical,
  Link2,
  Search,
  Trash2,
  UsersRound,
} from "lucide-react";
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
import { Kbd, KbdGroup } from "@vantyr/ui/components/kbd";
import { Spinner } from "@vantyr/ui/components/spinner";
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@vantyr/ui/components/tooltip";
import { api } from "@/api";
import { ruleKeys, ruleQueries } from "@/api/queries/rules";
import { useAgents } from "@/app/providers/useAgents";
import { useNotifications } from "@/app/providers/useNotifications";
import { useSession } from "@/app/providers/useSession";
import { openCommandMenu } from "@/app/shell/openCommandMenu";
import { WakeDialog } from "@/components/common/WakeDialog";
import {
  AgentDetailActions,
  AgentInternetAction,
  AgentQuickLinks,
} from "@/features/agent-detail/components/AgentDetailActions";
import { AGENT_QUICK_TOOL_META } from "@/features/agent-detail/lib/agentActionMeta";
import { capabilityAvailable } from "@/features/agent-detail/lib/agentCapabilities";
import type { AgentAction } from "@/features/agent-detail/lib/agentStatus";
import { useResolvedAgentInfo } from "@/features/agent-detail/useResolvedAgentInfo";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";
import {
  useCanAssignPeople,
  useCanMergeDevices,
  useCanRemoveDevice,
} from "@/features/devices/hooks/useDeviceCapabilities";
import { DevicePeopleDialog } from "./DevicePeople";
import { MergeDevicesDialog } from "./MergeDevices";
import { RemoveDeviceDialog } from "./RemoveDevice";

const { icon: TerminalIcon } = AGENT_QUICK_TOOL_META.terminal;
const { icon: FilesIcon } = AGENT_QUICK_TOOL_META.files;

const MOD_KEY =
  typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform)
    ? "⌘"
    : "Ctrl";

type Dialogs = "people" | "merge" | "remove" | null;

/**
 * The device header's quick actions, on every tab of the device: Terminal and Files, the internet
 * status, Power (or Wake on LAN), the ⌘K search and a ⋯ menu for the rest. Agent devices get all of
 * it; a device without an agent only gets the ⋯ menu (people, merge, remove).
 */
export function DeviceHeaderActions({
  device,
  rows,
}: {
  device: DeviceRow;
  rows: DeviceRow[];
}) {
  const base = `/devices/${device.key}`;
  const [dialog, setDialog] = useState<Dialogs>(null);
  const canAssign = useCanAssignPeople(device);
  const canMerge = useCanMergeDevices(device);
  const canRemove = useCanRemoveDevice(device);
  const agentId = device.agentId;
  return (
    <div className="flex flex-wrap items-center gap-2">
      {agentId ? <AgentActions agentId={agentId} base={base} /> : null}
      <Tooltip>
        <TooltipTrigger
          render={
            <Button
              variant="ghost"
              size="icon"
              aria-label="Search tools and devices"
              onClick={openCommandMenu}
              className="max-sm:hidden"
            />
          }
        >
          <Search />
        </TooltipTrigger>
        <TooltipContent>
          Search{" "}
          <KbdGroup>
            <Kbd>{MOD_KEY}</Kbd>
            <Kbd>K</Kbd>
          </KbdGroup>
        </TooltipContent>
      </Tooltip>
      <DropdownMenu>
        <DropdownMenuTrigger
          render={
            <Button
              variant="ghost"
              size="icon"
              aria-label="More device actions"
            />
          }
        >
          <EllipsisVertical />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-56">
          {agentId ? (
            <>
              {/* Terminal and Files sit in the header from md up; below that they live here. */}
              <DropdownMenuItem
                className="md:hidden"
                render={<Link to={`${base}/agent?tab=terminal`} />}
              >
                <TerminalIcon /> {AGENT_QUICK_TOOL_META.terminal.label}
              </DropdownMenuItem>
              <DropdownMenuItem
                className="md:hidden"
                render={<Link to={`${base}/agent?tab=files`} />}
              >
                <FilesIcon /> {AGENT_QUICK_TOOL_META.files.label}
              </DropdownMenuItem>
              <DropdownMenuSeparator className="md:hidden" />
            </>
          ) : null}
          {canAssign ? (
            <DropdownMenuItem onClick={() => setDialog("people")}>
              <UsersRound /> Assign people…
            </DropdownMenuItem>
          ) : null}
          {canMerge ? (
            <DropdownMenuItem onClick={() => setDialog("merge")}>
              <Link2 />{" "}
              {device.members ? "Device connections…" : "Merge devices…"}
            </DropdownMenuItem>
          ) : null}
          <DropdownMenuItem onClick={openCommandMenu}>
            <Search /> Search tools
            <KbdGroup className="ml-auto">
              <Kbd>{MOD_KEY}</Kbd>
              <Kbd>K</Kbd>
            </KbdGroup>
          </DropdownMenuItem>
          {canRemove ? (
            <>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                variant="destructive"
                onClick={() => setDialog("remove")}
              >
                <Trash2 /> Remove device…
              </DropdownMenuItem>
            </>
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>
      {dialog === "people" ? (
        <DevicePeopleDialog
          device={device}
          open
          onOpenChange={() => setDialog(null)}
        />
      ) : null}
      {dialog === "merge" ? (
        <MergeDevicesDialog
          device={device}
          rows={rows}
          open
          onOpenChange={() => setDialog(null)}
        />
      ) : null}
      {dialog === "remove" ? (
        <RemoveDeviceDialog
          device={device}
          open
          onOpenChange={() => setDialog(null)}
        />
      ) : null}
    </div>
  );
}

/** Terminal, Files, Internet and Power for the device's agent. */
function AgentActions({ agentId, base }: { agentId: string; base: string }) {
  const { user } = useSession();
  const { agents, agentInfo, send } = useAgents();
  const { info, warning, error } = useNotifications();
  const agent = agents[agentId];
  const { resolvedInfo } = useResolvedAgentInfo(
    agentId,
    agentInfo[agentId] ?? null,
  );
  const queryClient = useQueryClient();
  const role = user?.role ?? null;
  const [pendingAction, setPendingAction] = useState<AgentAction | null>(null);
  const [confirmAction, setConfirmAction] = useState<AgentAction | null>(null);
  const [confirmBlock, setConfirmBlock] = useState(false);
  const [wakeOpen, setWakeOpen] = useState(false);

  const internet = useQuery({
    ...ruleQueries.internetBlocked(agentId),
    select: (res) => Boolean(res.blocked),
  });
  const policy = useMutation({
    mutationFn: (blocked: boolean) =>
      api.agentInternetBlockedPut(agentId, { blocked }),
    onSuccess: (result) =>
      queryClient.setQueryData(ruleKeys.internetBlocked(agentId), result),
    onError: (e) =>
      error(
        "Internet change failed",
        String((e as { message?: string })?.message ?? e),
      ),
    onSettled: () => setConfirmBlock(false),
  });

  const agentName = agent?.name ?? "";
  const agentOnline = agent?.online ?? false;
  const runAction = useCallback(
    (action: AgentAction) => {
      // Backend: wake + all WS control commands are operator+ only.
      if (role === "viewer") {
        error("Not permitted", "Operators only.");
        return;
      }
      if (action === "wake-lan") {
        if (agentOnline) info("Already online", "No need to wake it.");
        else setWakeOpen(true);
        return;
      }
      if (!agentOnline) {
        warning("Agent offline", `Can't run "${action}".`);
        return;
      }
      const settle = () =>
        setTimeout(
          () => setPendingAction((prev) => (prev === action ? null : prev)),
          800,
        );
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
        warning("Lock sent", agentName);
        settle();
      } else if (action === "restart-host" || action === "shutdown-host") {
        setConfirmAction(action);
      }
    },
    [agentId, agentName, agentOnline, error, info, role, send, warning],
  );

  const confirmAndRun = () => {
    const action = confirmAction;
    setConfirmAction(null);
    if (!action) return;
    if (role === "viewer") {
      error("Not permitted", "Operators only.");
      return;
    }
    if (!agentOnline) {
      warning("Agent offline", `Can't run "${action}".`);
      return;
    }
    const restart = action === "restart-host";
    setPendingAction(action);
    send({
      type: "control",
      agent_id: agentId,
      cmd: { type: restart ? "RestartHost" : "ShutdownHost" },
    });
    warning(restart ? "Restart sent" : "Shutdown sent", agentName);
    setTimeout(
      () => setPendingAction((prev) => (prev === action ? null : prev)),
      800,
    );
  };

  if (!agent) return null;
  const isViewer = role === "viewer";
  return (
    <>
      <AgentQuickLinks base={base} online={agent.online} />
      <AgentInternetAction
        base={base}
        blocked={internet.data ?? null}
        canChange={role === "admin"}
        pending={policy.isPending}
        onRequestBlock={() => setConfirmBlock(true)}
        onAllow={() => policy.mutate(false)}
      />
      <AgentDetailActions
        agent={agent}
        isViewer={isViewer}
        systemControlAvailable={capabilityAvailable(
          resolvedInfo,
          "system_control",
        )}
        pendingAction={pendingAction}
        onAction={runAction}
      />

      <WakeDialog
        open={wakeOpen}
        onOpenChange={setWakeOpen}
        onSend={async (opts) => {
          setPendingAction("wake-lan");
          try {
            const result = await api.wakeAgent(agentId, opts);
            info(
              "Wake packet sent",
              `Sent to ${result.mac} (${result.broadcast}:${result.port}). Awakening is unconfirmed; wait for the agent to come online.`,
            );
          } catch (e) {
            error("Wake on LAN failed", String(e));
          } finally {
            setPendingAction(null);
          }
        }}
      />
      <AlertDialog
        open={
          confirmAction === "restart-host" || confirmAction === "shutdown-host"
        }
        onOpenChange={(open) => {
          if (!open) setConfirmAction(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {confirmAction === "restart-host"
                ? `Restart ${agentName}?`
                : `Shut down ${agentName}?`}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {confirmAction === "restart-host"
                ? "Unsaved work may be lost."
                : "You may need Wake on LAN to bring it back."}
            </AlertDialogDescription>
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
            <AlertDialogTitle>Block internet on {agentName}?</AlertDialogTitle>
            <AlertDialogDescription>
              Everything on the device loses internet access, except its
              connection to Vantyr.{" "}
              {agentOnline
                ? "This takes effect right away."
                : "The device is offline, so it applies when it reconnects."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={policy.isPending}>
              Cancel
            </AlertDialogCancel>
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
