import { Link, Navigate, Outlet, useLocation, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Menu } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { useMobileNavOpener } from "@/app/shell/useMobileNavOpener";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { useAgents } from "@/app/providers/useAgents";
import { useNow } from "@/features/network/lib/useNow";
import { primaryIp } from "@/features/fleet/lib/agentNetwork";
import {
  agentVersion,
  statusFor,
  formatLastSeen,
  liveUptimeSecs,
  statusHue,
  uptimePhrase,
  type AgentStatus,
} from "@/features/agent-detail/lib/agentStatus";
import { agentQueries } from "@/api/queries/agents";
import type { Agent, AgentInfo, AgentLiveStatus } from "@/api/types";
import { DeviceHeaderActions } from "./components/DeviceHeaderActions";
import { useOpenDevicePage } from "./lib/deviceNav";
import { DeviceContext } from "./deviceContext";
import { useDeviceRows } from "./hooks/useDeviceRows";
import { cn } from "@/lib/utils";
import { devicePresentation } from "./lib/deviceIcons";
import { CONNECTION_KINDS, connectedCount, type DeviceRow } from "./lib/deviceModel";
import { findDeviceRow } from "./lib/findDeviceRow";

const STATUS_LABEL: Record<AgentStatus, string> = {
  active: "Active",
  afk: "Away",
  connected: "Online",
  offline: "Offline",
};

/**
 * `/devices/:deviceKey` — one device. The header says which device it is and holds the actions you
 * want from any page (internet, power, more); the sidebar (`DeviceSidebarNav`) is the menu.
 */
export function DeviceLayout() {
  const { deviceKey = "" } = useParams();
  const { rows, loading } = useDeviceRows();
  const { pathname, search, hash } = useLocation();
  const row = findDeviceRow(rows, deviceKey);

  usePageHeader({
    title: row?.label ?? "Device",
    description: row ? devicePresentation(row.type, row.label).label : undefined,
    hideTopBar: true,
  });

  if (!row) {
    return loading ? (
      <div className="flex items-center justify-center gap-2 rounded-xl bg-card py-12 text-sm text-muted-foreground">
        <Spinner /> Loading…
      </div>
    ) : (
      <Navigate to="/" replace />
    );
  }

  const base = `/devices/${row.key}`;
  if (row.key !== deviceKey)
    return (
      <Navigate
        to={`${base}${pathname.replace(/^\/devices\/[^/]+/, "")}${search}${hash}`}
        replace
      />
    );
  const present = CONNECTION_KINDS.filter((kind) => row.connections[kind].state !== "none");
  const section = pathname.slice(base.length).replace(/^\//, "").split("/")[0];
  // A sub-page only exists for a connection the device has.
  if (section && !present.some((kind) => kind === section)) {
    return <Navigate to={base} replace />;
  }

  return (
    <DeviceContext.Provider value={row}>
      <div className="space-y-6 px-5 pt-6 pb-24 md:px-10 md:py-10">
        <header aria-label="Device header">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-4">
            <DeviceIdentity row={row} />
            <div className="ml-auto max-lg:ml-0 max-lg:w-full">
              <DeviceHeaderActions device={row} rows={rows} />
            </div>
          </div>
          <PhoneMenuButton row={row} />
        </header>
        <Outlet />
      </div>
    </DeviceContext.Provider>
  );
}

/** Phones have no sidebar on screen, so this names the open page and opens the device's menu. */
function PhoneMenuButton({ row }: { row: DeviceRow }) {
  const openNav = useMobileNavOpener();
  const page = useOpenDevicePage(row);
  if (!openNav) return null;
  return (
    <Button
      variant="outline"
      className="mt-4 w-full justify-start md:hidden"
      aria-label={`${page}. Open the device menu`}
      onClick={openNav}
    >
      <Menu aria-hidden="true" /> {page}
    </Button>
  );
}

/** The agent's own status when there is one; otherwise whether any connection is up. */
function deviceStatus(row: DeviceRow, agent: Agent | undefined, live: AgentLiveStatus | undefined) {
  if (agent) {
    const { status } = statusFor(agent, live);
    return { online: agent.online, label: STATUS_LABEL[status], hue: statusHue(status) };
  }
  return connectedCount(row) > 0
    ? { online: true, label: "Connected", hue: "text-success" }
    : { online: false, label: "Not connected", hue: "text-muted-foreground" };
}

function agentFacts(agent: Agent, info: AgentInfo | null, nowMs: number) {
  const version = agentVersion(info, agent);
  const uptime = agent.online ? liveUptimeSecs(info, nowMs) : null;
  return [
    info?.os_name,
    primaryIp(info),
    version && version !== "-" ? `v${version}` : null,
    uptime !== null ? uptimePhrase(uptime) : null,
    agent.online ? null : `Last seen ${formatLastSeen(agent.last_seen)}`,
  ];
}

/** Back button, device mark, name and status, and the one line of facts that tells devices apart. */
function DeviceIdentity({ row }: { row: DeviceRow }) {
  const presentation = devicePresentation(row.type, row.label);
  const TypeIcon = presentation.icon;
  const { agents, agentInfo, liveStatus } = useAgents();
  const agent = row.agentId ? agents[row.agentId] : undefined;
  const liveInfo = row.agentId ? (agentInfo[row.agentId] ?? null) : null;
  // The stored snapshot stands in until the agent has reported live; devices without an agent never ask.
  const storedInfo = useQuery({
    ...agentQueries.info(row.agentId ?? ""),
    enabled: Boolean(row.agentId) && !liveInfo,
  });
  const resolvedInfo = liveInfo ?? storedInfo.data?.info ?? null;
  const status = deviceStatus(row, agent, agent && liveStatus[agent.id]);
  const nowMs = useNow();
  const facts = (
    agent
      ? agentFacts(agent, resolvedInfo, nowMs)
      : [presentation.label, row.router?.address ?? row.agentNetwork?.[0]?.address]
  ).filter((fact): fact is string => Boolean(fact));

  return (
    <div className="flex min-w-0 flex-1 items-center gap-3 max-lg:basis-full">
      <Button
        variant="ghost"
        size="icon"
        aria-label="Devices"
        title="Back to devices"
        className="md:hidden"
        nativeButton={false}
        render={<Link to="/" />}
      >
        <ArrowLeft className="size-4" aria-hidden="true" />
      </Button>
      <div
        className={cn(
          "flex size-10 shrink-0 items-center justify-center rounded-xl border border-border/80 bg-card/55",
          status.online ? "text-success" : "text-muted-foreground",
        )}
        aria-hidden="true"
      >
        <TypeIcon size={20} />
      </div>
      <div className="min-w-0 flex-1">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5">
          <h1 className="truncate font-heading text-xl font-semibold tracking-tight md:text-2xl">
            {row.label}
          </h1>
          <span className={cn("text-sm font-medium", status.hue)}>{status.label}</span>
        </div>
        <p className="mt-0.5 flex flex-wrap items-center gap-x-5 gap-y-0.5 text-sm tabular-nums text-muted-foreground">
          {facts.map((fact) => (
            <span key={fact} className="whitespace-nowrap">
              {fact}
            </span>
          ))}
        </p>
      </div>
    </div>
  );
}
