import {
  Link,
  Navigate,
  Outlet,
  useLocation,
  useNavigate,
  useParams,
  useSearchParams,
} from "react-router-dom";
import { useEffect, useRef } from "react";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { SidebarTrigger } from "@vantyr/ui/components/sidebar";
import { Tabs, TabsList, TabsTrigger } from "@vantyr/ui/components/tabs";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { useAgents } from "@/app/providers/useAgents";
import { primaryIp } from "@/features/fleet/lib/agentNetwork";
import {
  AGENT_SECTION_META,
  AGENT_SECTION_ORDER,
  AGENT_SECTION_SUBTABS,
  agentSectionFromTabKey,
  agentTabFromParam,
  type AgentSectionId,
} from "@/features/agent-detail/lib/agentTabNav";
import {
  agentVersion,
  statusFor,
  statusTone,
  type AgentStatus,
} from "@/features/agent-detail/lib/agentStatus";
import { scrollSelectedIntoView } from "@/features/agent-detail/lib/scrollSelectedIntoView";
import type { NetworkConnectionKind } from "@/api/types";
import { agentQueries } from "@/api/queries/agents";
import { DeviceHeaderActions } from "./components/DeviceHeaderActions";
import { DeviceContext } from "./deviceContext";
import { useDeviceRows } from "./hooks/useDeviceRows";
import { cn } from "@/lib/utils";
import { devicePresentation } from "./lib/deviceIcons";
import {
  CONNECTION_KINDS,
  connectedCount,
  type DeviceRow,
} from "./lib/deviceModel";
import { findDeviceRow } from "./lib/findDeviceRow";
import { CONNECTION_LABEL } from "./lib/identity";

const STATUS_LABEL: Record<AgentStatus, string> = {
  active: "Active",
  afk: "Away",
  connected: "Online",
  offline: "Offline",
};

/**
 * `/devices/:deviceKey` — one device, one workspace. The header carries who it is and the actions
 * you want in one click on any tab; the tab bar is Overview, then the agent's sections (Live,
 * Activity, Monitor, Manage, Settings), then DNS and Proxy for a device that has those connections.
 * A connection the device does not have adds nothing. `?tab=` keeps picking the tool inside a
 * section, so every earlier address still works.
 */
export function DeviceLayout() {
  const { deviceKey = "" } = useParams();
  const { rows, loading } = useDeviceRows();
  const { pathname, search, hash } = useLocation();
  const [searchParams] = useSearchParams();
  const navigate = useNavigate();
  const row = findDeviceRow(rows, deviceKey);

  usePageHeader({
    title: row?.label ?? "Device",
    description: row
      ? devicePresentation(row.type, row.label).label
      : undefined,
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
  const present = CONNECTION_KINDS.filter(
    (kind) => row.connections[kind].state !== "none",
  );
  const section = pathname.slice(base.length).replace(/^\//, "").split("/")[0];
  // A sub-page only exists for a connection the device has.
  if (section && !present.some((kind) => kind === section)) {
    return <Navigate to={base} replace />;
  }
  const hasAgent = present.includes("agent");
  const active: string =
    section === "agent"
      ? agentSectionFromTabKey(agentTabFromParam(searchParams.get("tab")))
      : section || "overview";
  const openTab = (value: string) => {
    if (value === "overview") navigate(base);
    else if (value === "dns" || value === "proxy") navigate(`${base}/${value}`);
    else {
      const first = AGENT_SECTION_SUBTABS[value as AgentSectionId][0];
      navigate(`${base}/agent?tab=${first}`);
    }
  };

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
          <DeviceTabs
            active={active}
            hasAgent={hasAgent}
            connections={present.filter((kind) => kind !== "agent")}
            onOpen={openTab}
          />
        </header>
        <Outlet />
      </div>
    </DeviceContext.Provider>
  );
}

/** Overview, the agent's sections, then DNS and Proxy. It scrolls sideways on a phone, keeping the open tab in view. */
function DeviceTabs({
  active,
  hasAgent,
  connections,
  onOpen,
}: {
  active: string;
  hasAgent: boolean;
  connections: NetworkConnectionKind[];
  onOpen: (value: string) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => scrollSelectedIntoView(ref.current), [active]);
  return (
    <div className="mt-5 border-b">
      <Tabs value={active} onValueChange={(value) => onOpen(String(value))}>
        <div ref={ref} className="overflow-x-auto [scrollbar-width:none]">
          <TabsList
            variant="line"
            aria-label="Device sections"
            className="h-10"
          >
            <SectionTab value="overview">Overview</SectionTab>
            {hasAgent &&
              AGENT_SECTION_ORDER.map((id) => (
                <SectionTab key={id} value={id}>
                  {AGENT_SECTION_META[id].label}
                </SectionTab>
              ))}
            {connections.map((kind) => (
              <SectionTab key={kind} value={kind}>
                {CONNECTION_LABEL[kind]}
              </SectionTab>
            ))}
          </TabsList>
        </div>
      </Tabs>
    </div>
  );
}

function SectionTab({ value, children }: { value: string; children: string }) {
  return (
    <TabsTrigger
      value={value}
      // The underline sits on the bar's own border, inside the scroller, so it is never clipped.
      className="flex-none px-3.5 group-data-horizontal/tabs:after:bottom-0"
    >
      {children}
    </TabsTrigger>
  );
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
  const status = agent ? statusFor(agent, liveStatus[agent.id]) : null;
  const tone = status ? statusTone(status.status) : null;
  const online = agent ? agent.online : connectedCount(row) > 0;
  const address = row.router?.address ?? row.agentNetwork?.[0]?.address;
  const ip = agent ? primaryIp(resolvedInfo) : address;
  const version = agent ? agentVersion(resolvedInfo, agent) : null;
  const os = agent ? resolvedInfo?.os_name : presentation.label;

  return (
    <div className="flex min-w-0 flex-1 items-center gap-3 max-lg:basis-full">
      <SidebarTrigger className="md:hidden" />
      <Button
        variant="ghost"
        size="icon"
        aria-label="Devices"
        title="Back to devices"
        nativeButton={false}
        render={<Link to="/" />}
      >
        <ArrowLeft className="size-4" aria-hidden="true" />
      </Button>
      <div
        className={
          online
            ? "flex size-10 shrink-0 items-center justify-center rounded-xl border border-border/80 bg-card/55 text-success"
            : "flex size-10 shrink-0 items-center justify-center rounded-xl border border-border/80 bg-card/55 text-muted-foreground"
        }
        aria-hidden="true"
      >
        <TypeIcon size={20} />
      </div>
      <div className="min-w-0 flex-1">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5">
          <h1 className="truncate font-heading text-xl font-semibold tracking-tight md:text-2xl">
            {row.label}
          </h1>
          <span
            className={`inline-flex items-center gap-1.5 text-sm font-medium ${
              tone
                ? tone.text
                : online
                  ? "text-success"
                  : "text-muted-foreground"
            }`}
          >
            <span
              className="size-2 rounded-full"
              style={{
                background: tone
                  ? tone.dot
                  : online
                    ? "var(--success)"
                    : "var(--muted-foreground)",
              }}
              aria-hidden="true"
            />
            {status
              ? STATUS_LABEL[status.status]
              : online
                ? "Connected"
                : "Not connected"}
          </span>
        </div>
        <p className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-sm text-muted-foreground">
          {[
            os ? { key: "os", text: os, mono: false } : null,
            ip ? { key: "ip", text: ip, mono: true } : null,
            version && version !== "-"
              ? { key: "v", text: `v${version}`, mono: true }
              : null,
          ]
            .filter((part) => part !== null)
            .map((part) => (
              // The dot sits before an item, only where the line is known to hold them all.
              <span
                key={part.key}
                className={cn(
                  "whitespace-nowrap sm:not-first:before:mr-3 sm:not-first:before:content-['·']",
                  part.mono && "font-mono",
                )}
              >
                {part.text}
              </span>
            ))}
        </p>
      </div>
    </div>
  );
}
