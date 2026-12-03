import { Link, Navigate, Outlet, useLocation, useNavigate, useParams } from "react-router-dom";
import { ArrowLeft } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { SidebarTrigger } from "@vantyr/ui/components/sidebar";
import { Tabs, TabsList, TabsTrigger } from "@vantyr/ui/components/tabs";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { RemoveDevice } from "./components/RemoveDevice";
import { MergeDevices } from "./components/MergeDevices";
import { DevicePeople } from "./components/DevicePeople";
import { DeviceContext } from "./deviceContext";
import { useDeviceRows } from "./hooks/useDeviceRows";
import { devicePresentation } from "./lib/deviceIcons";
import { CONNECTION_KINDS, connectedCount } from "./lib/deviceModel";
import { CONNECTION_LABEL } from "./lib/identity";

/**
 * `/devices/:deviceKey` — one device. The Overview is always there; each connection the device has
 * adds its own sub-page (Agent, DNS, Proxy), and a connection it does not have adds nothing.
 */
export function DeviceLayout() {
  const { deviceKey = "" } = useParams();
  const { rows, loading } = useDeviceRows();
  const { pathname, search, hash } = useLocation();
  const navigate = useNavigate();
  const row = rows.find(
    (candidate) =>
      candidate.key === deviceKey ||
      `agent:${candidate.agentId}` === deviceKey ||
      candidate.members?.some((member) => member.id === deviceKey),
  );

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
  const active = section ? `${base}/${section}` : base;
  const presentation = devicePresentation(row.type, row.label);
  const TypeIcon = presentation.icon;
  const online = connectedCount(row) > 0;

  return (
    <DeviceContext.Provider value={row}>
      <div className="space-y-6 px-5 pt-6 pb-24 md:px-10 md:py-10">
        <header aria-label="Device header">
          <div className="flex flex-wrap items-center gap-3">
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
                  ? "flex size-10 shrink-0 items-center justify-center rounded-xl border border-border/70 text-success"
                  : "flex size-10 shrink-0 items-center justify-center rounded-xl border border-border/70 text-muted-foreground"
              }
              aria-hidden="true"
            >
              <TypeIcon size={20} />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
                <h1 className="truncate font-heading text-xl font-semibold tracking-tight md:text-2xl">
                  {row.label}
                </h1>
                <span
                  className={
                    online
                      ? "inline-flex items-center gap-2 text-sm font-medium text-success"
                      : "inline-flex items-center gap-2 text-sm font-medium text-muted-foreground"
                  }
                >
                  {online ? "Connected" : "Not connected"}
                </span>
              </div>
              <p className="text-sm text-muted-foreground">
                {presentation.label}
                {row.router?.address || row.agentNetwork?.[0]?.address
                  ? ` / ${row.router?.address ?? row.agentNetwork?.[0]?.address}`
                  : ""}
              </p>
            </div>
            <MergeDevices device={row} rows={rows} />
            <RemoveDevice device={row} compact />
            <div className="ml-auto shrink-0 max-sm:ml-0 max-sm:basis-full">
              <DevicePeople device={row} />
            </div>
          </div>
          <div className="mt-5 border-b">
            <div className="-mb-px">
              <Tabs value={active} onValueChange={(value) => navigate(String(value))}>
                <TabsList variant="line" aria-label="Device sections">
                  <TabsTrigger value={base}>Overview</TabsTrigger>
                  {present.map((kind) => (
                    <TabsTrigger key={kind} value={`${base}/${kind}`}>
                      {CONNECTION_LABEL[kind]}
                    </TabsTrigger>
                  ))}
                </TabsList>
              </Tabs>
            </div>
          </div>
        </header>
        <Outlet />
      </div>
    </DeviceContext.Provider>
  );
}
