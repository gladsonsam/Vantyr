import { useEffect, type ReactNode } from "react";
import { Navigate, useLocation, useParams } from "react-router-dom";
import { Menu } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { useAgents } from "@/app/providers/useAgents";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { PageOutlet } from "@/app/shell/PageOutlet";
import { useMobileNavOpener } from "@/app/shell/useMobileNavOpener";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { HouseholdRuntime } from "@/features/network/runtime/HouseholdRuntime";
import { DeviceHeader } from "./components/DeviceHeader";
import { useOpenDevicePage } from "./lib/deviceNav";
import { DeviceContext } from "./deviceContext";
import { useDeviceRows } from "./hooks/useDeviceRows";
import { CONNECTION_KINDS, type DeviceRow } from "./lib/deviceModel";
import { findDeviceRow } from "./lib/findDeviceRow";

/**
 * `/devices/:deviceKey` — one device. The header says which device it is and holds the actions you
 * want from any page (internet, power, more); the sidebar (`DeviceSidebarNav`) is the menu.
 */
export function DeviceLayout() {
  const { deviceKey = "" } = useParams();
  const { rows, loading, failed } = useDeviceRows();
  const { retry } = useAgents();
  const { pathname, search, hash } = useLocation();
  const row = findDeviceRow(rows, deviceKey);

  usePageHeader({
    title: row?.label ?? "Device",
    hideTopBar: true,
  });

  if (!row) {
    if (failed && !loading) {
      return (
        <div className="p-5 md:p-10">
          <LoadFailedCard
            message="Couldn’t load this device"
            detail="The server didn’t answer."
            onRetry={() => void retry()}
          />
        </div>
      );
    }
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
  // A sub-page only exists for a connection the device has. DNS always opens: it can be asked for
  // before the network data is here, and an empty log says more than being sent elsewhere.
  if (section && section !== "dns" && !present.some((kind) => kind === section)) {
    return <Navigate to={base} replace />;
  }

  return (
    <DeviceContext.Provider value={row}>
      <div data-shared-scope className="space-y-6 px-5 pt-6 pb-24 md:px-10 md:py-10">
        <DeviceTitle row={row} />
        <header aria-label="Device header">
          <DeviceHeader row={row} rows={rows} />
          <PhoneMenuButton row={row} />
        </header>
        <NetworkData>
          <PageOutlet page={`${pathname} ${new URLSearchParams(search).get("tab") ?? ""}`} />
        </NetworkData>
      </div>
    </DeviceContext.Provider>
  );
}

/** The pages below read lookups and statistics of the home this device is in. */
function NetworkData({ children }: { children: ReactNode }) {
  const access = useNetworkAccess();
  if (access.state !== "ready") return children;
  return <HouseholdRuntime householdId={access.household.id}>{children}</HouseholdRuntime>;
}

/** The browser tab and history list name the open page and the device. */
function DeviceTitle({ row }: { row: DeviceRow }) {
  const page = useOpenDevicePage(row);
  useEffect(() => {
    document.title = `${page} - ${row.label} - Vantyr`;
  }, [page, row.label]);
  return null;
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
