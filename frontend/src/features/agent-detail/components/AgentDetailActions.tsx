import { Link } from "react-router-dom";
import { ChevronDown, Globe, ShieldCheck } from "lucide-react";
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
import { Spinner } from "@vantyr/ui/components/spinner";
import type { Agent } from "@/api/types";
import type { AgentAction } from "@/features/agent-detail/lib/agentStatus";
import {
  AGENT_POWER_ACTION_META,
  AGENT_QUICK_TOOL_META,
} from "@/features/agent-detail/lib/agentActionMeta";
import type { InternetBlocker } from "@/features/remote/lib/blocking";
import { cn } from "@/lib/utils";

const { wake: WAKE, lock: LOCK, restart: RESTART, shutdown: SHUTDOWN } = AGENT_POWER_ACTION_META;
const { control: BLOCKING } = AGENT_QUICK_TOOL_META;

interface AgentDetailActionsProps {
  agent: Agent;
  isViewer: boolean;
  systemControlAvailable: boolean;
  pendingAction: AgentAction | null;
  onAction: (action: AgentAction) => void;
  className?: string;
}

/**
 * Power actions of a device: one "Power" menu while it is online (restart and shut down still
 * confirm), a "Wake on LAN" button while it is offline. Labels and icons match the fleet menu.
 */
export function AgentDetailActions({
  agent,
  isViewer,
  systemControlAvailable,
  pendingAction,
  onAction,
  className,
}: AgentDetailActionsProps) {
  if (isViewer) return null;
  const powerPending =
    pendingAction === "lock-host" ||
    pendingAction === "restart-host" ||
    pendingAction === "shutdown-host";
  return (
    <div className={cn("flex shrink-0 items-center gap-2", className)}>
      {agent.online ? (
        <DropdownMenu>
          <DropdownMenuTrigger
            render={
              <Button
                variant="outline"
                disabled={!systemControlAvailable}
                aria-label="Power actions"
              />
            }
          >
            {powerPending ? <Spinner /> : <SHUTDOWN.icon />}
            <span className="hidden sm:inline">Power</span>
            <ChevronDown className="opacity-60" />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-44">
            <DropdownMenuItem onClick={() => onAction("lock-host")}>
              <LOCK.icon /> {LOCK.label}
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => onAction("restart-host")}>
              <RESTART.icon /> {RESTART.label}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onClick={() => onAction("shutdown-host")}>
              <SHUTDOWN.icon /> {SHUTDOWN.label}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      ) : (
        <Button
          variant="outline"
          disabled={pendingAction === "wake-lan"}
          onClick={() => onAction("wake-lan")}
          aria-label={WAKE.label}
        >
          {pendingAction === "wake-lan" ? <Spinner /> : <WAKE.icon />}
          <span className="hidden sm:inline">{WAKE.label}</span>
        </Button>
      )}
    </div>
  );
}

interface AgentInternetActionProps {
  base: string;
  blocked: boolean | null;
  /** Only admins can change the internet policy; everyone else gets a link to the Blocking tab. */
  canChange: boolean;
  pending: boolean;
  /** The rule elsewhere that decides, when the switch here can't. */
  blocker: InternetBlocker | null;
  onRequestBlock: () => void;
  onAllow: () => void;
}

/** Internet access as a status button: Allowed or Blocked, with the change one click away. */
export function AgentInternetAction({
  base,
  blocked,
  canChange,
  pending,
  blocker,
  onRequestBlock,
  onAllow,
}: AgentInternetActionProps) {
  const label = blocked == null ? "Internet" : blocked ? "Blocked" : "Allowed";
  const tone =
    blocked == null ? "text-muted-foreground" : blocked ? "text-destructive" : "text-success";
  const face = (
    <>
      {pending ? <Spinner /> : <Globe className={tone} />}
      <span className="text-muted-foreground max-sm:hidden">Internet</span>
      <span className={cn("font-semibold", tone)}>{label}</span>
    </>
  );
  if (!canChange) {
    return (
      <Button
        variant="outline"
        nativeButton={false}
        aria-label={`Internet ${label}: open Blocking`}
        render={<Link to={`${base}/agent?tab=control`} />}
      >
        {face}
      </Button>
    );
  }
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button variant="outline" disabled={pending} aria-label={`Internet ${label}: change`} />
        }
      >
        {face}
        <ChevronDown className="opacity-60" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className={blocker ? "w-64" : "w-52"}>
        {blocker ? (
          <DropdownMenuGroup>
            <DropdownMenuLabel className="font-normal">
              <span className="block font-medium text-foreground">Blocked by {blocker.rule}</span>
              That rule is for {blocker.appliesTo}.
            </DropdownMenuLabel>
            <DropdownMenuItem render={<Link to={blocker.to} />}>
              <ShieldCheck /> Open rule
            </DropdownMenuItem>
          </DropdownMenuGroup>
        ) : blocked ? (
          <DropdownMenuItem onClick={onAllow}>
            <Globe /> Allow internet
          </DropdownMenuItem>
        ) : (
          <DropdownMenuItem variant="destructive" onClick={onRequestBlock}>
            <Globe /> Block internet…
          </DropdownMenuItem>
        )}
        <DropdownMenuSeparator />
        <DropdownMenuItem render={<Link to={`${base}/agent?tab=control`} />}>
          <BLOCKING.icon /> Open {BLOCKING.label}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
