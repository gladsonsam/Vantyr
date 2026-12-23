import type { ReactNode } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import {
  ArrowLeft,
  CalendarPlus,
  Moon,
  Network,
  Package,
  Power,
  Shapes,
  UserRound,
  UsersRound,
  Wifi,
  WifiOff,
  type LucideIcon,
} from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { agentQueries } from "@/api/queries/agents";
import { useServerVersionPayload } from "@/api/serverVersionStore";
import type { Agent, AgentInfo, AgentLiveStatus } from "@/api/types";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { onPlainClick } from "@/app/shell/sharedNavigation";
import { CopyValue } from "@/components/common/CopyValue";
import {
  agentVersion,
  formatLastSeen,
  liveUptimeSecs,
  osFromInfo,
  statusFor,
} from "@/features/agent-detail/lib/agentStatus";
import { AgentUpdateAction } from "@/features/agent-update/AgentUpdateAction";
import {
  agentUpdateState,
  requestAgentUpdate,
  useAgentUpdateRequests,
} from "@/features/agent-update/agentUpdates";
import { primaryIp } from "@/features/fleet/lib/agentNetwork";
import { shortUserName } from "@/features/fleet/lib/fleetUtils";
import { useNow } from "@/features/network/lib/useNow";
import { cn } from "@/lib/utils";
import { agentIcon, devicePresentation } from "../lib/deviceIcons";
import { connectedCount, type DeviceRow } from "../lib/deviceModel";
import { deviceLastSeen } from "../lib/devicePriority";
import { agentName } from "../lib/deviceName";
import { closeDevice } from "../lib/deviceTransition";
import { DeviceHeaderActions } from "./DeviceHeaderActions";
import { DeviceMark, type MarkPower, type MarkShape } from "./DeviceMark";

/** A length of time in its largest useful unit ("3 days"). */
function largestUnit(secs: number): string {
  const [n, unit] =
    secs >= 86400
      ? [Math.floor(secs / 86400), "day"]
      : secs >= 3600
        ? [Math.floor(secs / 3600), "hour"]
        : [Math.max(1, Math.floor(secs / 60)), "min"];
  return `${n} ${unit}${n === 1 || unit === "min" ? "" : "s"}`;
}

interface DeviceState {
  power: MarkPower;
  icon: LucideIcon;
  /** Said to screen readers and on hover; the icon and colour say it to everyone else. */
  label: string;
  /** The time that matters in this state: idle, up, or since it was last seen. */
  value: string;
}

function agentState(
  agent: Agent,
  live: AgentLiveStatus | undefined,
  info: AgentInfo | null,
  nowMs: number,
): DeviceState {
  const { status } = statusFor(agent, live);
  if (status === "offline")
    return {
      power: "off",
      icon: WifiOff,
      label: "Offline, last seen",
      value: formatLastSeen(agent.last_seen),
    };
  if (status === "afk")
    return {
      power: "away",
      icon: Moon,
      label: "Away for",
      value: live?.idleSinceMs ? largestUnit((nowMs - live.idleSinceMs) / 1000) : "Away",
    };
  const uptime = liveUptimeSecs(info, nowMs);
  return uptime === null
    ? { power: "on", icon: Wifi, label: "Status", value: "Online" }
    : { power: "on", icon: Power, label: "Online, up", value: largestUnit(uptime) };
}

function networkState(row: DeviceRow): DeviceState {
  const seen = deviceLastSeen(row);
  const value = seen ? formatLastSeen(seen) : null;
  return connectedCount(row) > 0
    ? { power: "on", icon: Wifi, label: "Connected, last seen", value: value ?? "Connected" }
    : { power: "off", icon: WifiOff, label: "Not connected, last seen", value: value ?? "Never" };
}

function markShape(agent: Agent | undefined): MarkShape {
  if (!agent) return "other";
  if (agent.icon === "laptop") return "laptop";
  return !agent.icon || agent.icon === "monitor" ? "monitor" : "other";
}

const STATE_HUE: Record<MarkPower, string> = {
  on: "text-success",
  away: "text-warning",
  off: "text-muted-foreground",
};

/** Which device this is, drawn rather than described, with the actions wanted from any of its pages. */
export function DeviceHeader({ row, rows }: { row: DeviceRow; rows: DeviceRow[] }) {
  return (
    <div className="flex flex-wrap items-center gap-x-6 gap-y-5">
      <DeviceIdentity row={row} />
      <div className={cn("ml-auto", row.agentId && "max-lg:ml-0 max-lg:w-full")}>
        <DeviceHeaderActions device={row} rows={rows} />
      </div>
    </div>
  );
}

function DeviceIdentity({ row }: { row: DeviceRow }) {
  const navigate = useNavigate();
  const { agents, agentInfo, liveStatus } = useAgents();
  const agentId = row.agentId ?? "";
  const agent = agents[agentId] as Agent | undefined;
  const reported = agentInfo[agentId] ?? null;
  // The stored snapshot stands in until the agent has reported live; devices without an agent never ask.
  const stored = useQuery({
    ...agentQueries.info(agentId),
    enabled: agentId !== "" && !reported,
  });
  const info = reported ?? stored.data?.info ?? null;
  const nowMs = useNow();
  const state = agent ? agentState(agent, liveStatus[agent.id], info, nowMs) : networkState(row);

  return (
    <div
      className={cn(
        "flex min-w-0 flex-1 items-center gap-4 md:gap-5",
        row.agentId && "max-lg:basis-full",
      )}
    >
      <Button
        variant="ghost"
        size="icon"
        aria-label="Devices"
        title="Back to devices"
        className="-mr-2 md:hidden"
        nativeButton={false}
        render={<Link to="/" onClick={onPlainClick(() => closeDevice(row, () => navigate("/")))} />}
      >
        <ArrowLeft className="size-4" aria-hidden="true" />
      </Button>
      <DeviceMark
        shape={markShape(agent)}
        power={state.power}
        os={osFromInfo(info)}
        icon={agent ? agentIcon(agent.icon) : devicePresentation(row.type, row.label).icon}
      />
      <div className="min-w-0 flex-1">
        <h1
          data-shared="name"
          className="truncate font-heading text-2xl font-semibold tracking-tight md:text-3xl"
        >
          {row.label}
        </h1>
        <ul className="mt-1.5 flex flex-wrap items-center gap-x-5 gap-y-1 text-sm tabular-nums text-foreground/80">
          <Fact icon={state.icon} label={state.label} hue={STATE_HUE[state.power]}>
            {state.value}
          </Fact>
          <DeviceFacts row={row} agent={agent} info={info} nowMs={nowMs} />
        </ul>
      </div>
    </div>
  );
}

/** Address, agent version (or what kind of device it is) and whose it is. */
function DeviceFacts({
  row,
  agent,
  info,
  nowMs,
}: {
  row: DeviceRow;
  agent: Agent | undefined;
  info: AgentInfo | null;
  nowMs: number;
}) {
  const address = agent ? primaryIp(info) : (row.router?.address ?? row.agentNetwork?.[0]?.address);
  const people = row.people.map(({ person }) => person.display_name).join(", ");
  const signedIn = agent?.online && info ? shortUserName(info.current_user) : null;
  return (
    <>
      {address ? (
        <Fact icon={Network} label="Address">
          <CopyValue text={address} label="address" className="-mr-5" />
        </Fact>
      ) : null}
      {agent ? (
        <VersionFact agent={agent} info={info} nowMs={nowMs} />
      ) : (
        <Fact icon={Shapes} label="Type">
          {devicePresentation(row.type, row.label).label}
        </Fact>
      )}
      {signedIn !== null ? (
        <Fact icon={UserRound} label="Signed in">
          {signedIn || "Nobody signed in"}
        </Fact>
      ) : null}
      {people && people.toLowerCase() !== signedIn?.toLowerCase() ? (
        <Fact icon={UsersRound} label="Used by">
          {people}
        </Fact>
      ) : null}
      {!agent && row.createdAt ? (
        <Fact icon={CalendarPlus} label="Added">
          {formatLastSeen(row.createdAt)}
        </Fact>
      ) : null}
    </>
  );
}

function Fact({
  icon: Icon,
  label,
  hue = "text-muted-foreground",
  children,
}: {
  icon: LucideIcon;
  label: string;
  hue?: string;
  children: ReactNode;
}) {
  return (
    <li title={label} className="inline-flex min-h-6 min-w-0 items-center gap-2">
      <Icon className={cn("size-4 shrink-0", hue)} aria-hidden="true" />
      <span className="sr-only">{label}</span>
      {children}
    </li>
  );
}

/** The agent's version, with the way to a newer one next to it. */
function VersionFact({
  agent,
  info,
  nowMs,
}: {
  agent: Agent;
  info: AgentInfo | null;
  nowMs: number;
}) {
  const { user } = useSession();
  const version = agentVersion(info, agent);
  const request = useAgentUpdateRequests()[agent.id];
  const state = agentUpdateState({
    version,
    latest: useServerVersionPayload()?.latest_agent_version,
    online: agent.online,
    os: osFromInfo(info),
    request,
    now: nowMs,
  });
  if (version === "-") return null;
  return (
    <Fact icon={Package} label="Agent version">
      {version}
      <AgentUpdateAction
        state={state}
        name={agentName(agent, info)}
        canOperate={user?.role !== "viewer"}
        onUpdate={() => void requestAgentUpdate(agent.id, version)}
      />
    </Fact>
  );
}
