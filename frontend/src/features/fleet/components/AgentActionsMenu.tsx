import { ArrowUpCircle, MoreHorizontal, SquareArrowOutUpRight, Trash2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import {
  AGENT_POWER_ACTION_META,
  AGENT_QUICK_TOOL_META,
  type AgentQuickToolKey,
} from "@/features/agent-detail/lib/agentActionMeta";
import type { FleetRow } from "@/features/fleet/types";

export type PowerAction = "wake" | "lock" | "restart" | "shutdown";

export interface AgentActionHandlers {
  onOpen: (row: FleetRow) => void;
  onActivity: (row: FleetRow) => void;
  /** Jump straight into one of the device's tools. */
  onOpenTool: (row: FleetRow, tab: AgentQuickToolKey) => void;
  onPower: (row: FleetRow, action: PowerAction) => void;
  /** Install the latest agent on the device. */
  onUpdate: (row: FleetRow) => void;
  onRemove?: (row: FleetRow) => void;
  canOperate: boolean;
  removalBusy?: boolean;
}

export function AgentActionsMenu({
  row,
  handlers,
}: {
  row: FleetRow;
  handlers: AgentActionHandlers;
}) {
  const { onOpen, onActivity, onOpenTool, onPower, onUpdate, onRemove, canOperate, removalBusy } =
    handlers;
  const activity = AGENT_QUICK_TOOL_META.activity;
  const wake = AGENT_POWER_ACTION_META.wake;
  const lock = AGENT_POWER_ACTION_META.lock;
  const restart = AGENT_POWER_ACTION_META.restart;
  const shutdown = AGENT_POWER_ACTION_META.shutdown;
  // Terminal and Files reach into the running device, so they need it online and an operator.
  const reachable = row.online && canOperate;
  const tools: { key: AgentQuickToolKey; disabled: boolean }[] = [
    { key: "terminal", disabled: !reachable },
    { key: "files", disabled: !reachable },
    { key: "control", disabled: false },
    { key: "settings", disabled: false },
  ];
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={`More actions for ${row.displayName}`}
          />
        }
        onClick={(event) => event.stopPropagation()}
      >
        <MoreHorizontal />
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="end"
        className="w-52"
        onClick={(event) => event.stopPropagation()}
      >
        <DropdownMenuGroup>
          <DropdownMenuLabel className="truncate">{row.displayName}</DropdownMenuLabel>
          <DropdownMenuItem onClick={() => onOpen(row)}>
            <SquareArrowOutUpRight /> Open device
          </DropdownMenuItem>
          <DropdownMenuItem onClick={() => onActivity(row)}>
            <activity.icon /> {activity.label}
          </DropdownMenuItem>
        </DropdownMenuGroup>
        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          <DropdownMenuLabel>Tools</DropdownMenuLabel>
          {tools.map(({ key, disabled }) => {
            const meta = AGENT_QUICK_TOOL_META[key];
            return (
              <DropdownMenuItem key={key} disabled={disabled} onClick={() => onOpenTool(row, key)}>
                <meta.icon /> {meta.label}
              </DropdownMenuItem>
            );
          })}
          {canOperate && (row.update === "available" || row.update === "failed") && (
            <DropdownMenuItem onClick={() => onUpdate(row)}>
              <ArrowUpCircle /> Update agent
            </DropdownMenuItem>
          )}
        </DropdownMenuGroup>
        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          <DropdownMenuLabel>{canOperate ? "Power" : "Power / view only"}</DropdownMenuLabel>
          {row.online ? (
            <>
              <DropdownMenuItem disabled={!canOperate} onClick={() => onPower(row, "lock")}>
                <lock.icon /> {lock.label}
              </DropdownMenuItem>
              <DropdownMenuItem disabled={!canOperate} onClick={() => onPower(row, "restart")}>
                <restart.icon /> {restart.label}
              </DropdownMenuItem>
              <DropdownMenuItem
                disabled={!canOperate}
                variant="destructive"
                onClick={() => onPower(row, "shutdown")}
              >
                <shutdown.icon /> {shutdown.label}
              </DropdownMenuItem>
            </>
          ) : (
            <DropdownMenuItem disabled={!canOperate} onClick={() => onPower(row, "wake")}>
              <wake.icon /> {wake.label}
            </DropdownMenuItem>
          )}
        </DropdownMenuGroup>
        {onRemove && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              disabled={removalBusy}
              onClick={() => onRemove(row)}
            >
              <Trash2 /> Remove device…
            </DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
