import { lazy, Suspense, useMemo, type ReactNode } from "react";
import { Link, Navigate, useLocation, useParams, useSearchParams } from "react-router-dom";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { useDeviceRows } from "@/features/devices/hooks/useDeviceRows";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { PageLoading } from "@/features/network/components/PageLoading";
import { WebProtectionTabs } from "@/features/network/proxy/ProxyLayout";
import { HouseholdRuntime } from "@/features/network/runtime/HouseholdRuntime";
import { DnsLogView, type DeviceOption } from "./DnsLogView";

const WebRequests = lazy(() =>
  import("../proxy/ProxyHistoryPage").then((module) => ({ default: module.ProxyHistoryPage })),
);

function ActivityViews({
  home,
  scoped = false,
  children,
}: {
  home: string;
  scoped?: boolean;
  children: ReactNode;
}) {
  const [params] = useSearchParams();
  const web = params.get("view") === "web";
  return (
    <div className="space-y-5">
      <nav aria-label="Activity type" className="flex gap-5 border-b border-border pb-3 text-sm">
        <Link
          to="?source=dns"
          aria-current={!web ? "page" : undefined}
          className={
            !web ? "font-medium text-foreground" : "text-muted-foreground hover:text-foreground"
          }
        >
          DNS
        </Link>
        <Link
          to="?view=web"
          aria-current={web ? "page" : undefined}
          className={
            web ? "font-medium text-foreground" : "text-muted-foreground hover:text-foreground"
          }
        >
          Web requests
        </Link>
      </nav>
      {web ? (
        <Suspense fallback={<PageLoading />}>
          <WebRequests householdId={home} scoped={scoped} />
        </Suspense>
      ) : (
        children
      )}
    </div>
  );
}

/** The first page of DNS: what the devices on the network looked up, newest first. */
export function DnsQueryLogPage() {
  return <NetworkDnsActivity />;
}

/** The websites people opened through the web proxy. DNS has its own query log. */
export function WebRequestsPage() {
  const home = useNetworkHousehold();
  const admin = useNetworkAdmin(home.id);
  return (
    <div className="space-y-6">
      {admin ? <WebProtectionTabs /> : null}
      <Suspense fallback={<PageLoading />}>
        <WebRequests householdId={home.id} scoped={!admin} />
      </Suspense>
    </div>
  );
}

/** `/network/activity` held both logs; its links and filters still open the right one. */
export function LegacyActivityRoute() {
  const { search } = useLocation();
  const web = new URLSearchParams(search).get("view") === "web";
  return <Navigate replace to={web ? "/network/web-requests" : `/network/dns${search}`} />;
}

function NetworkDnsActivity() {
  const { rows } = useDeviceRows();
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const devices = useMemo(() => deviceOptions(rows), [rows]);
  return (
    <DnsLogView
      devices={devices}
      shareLink={isAdmin ? `/network/activity/${household.id}` : null}
    />
  );
}

/** Every household device, also those shown as one device: each keeps its own lookups. */
function deviceOptions(rows: DeviceRow[]): DeviceOption[] {
  return rows
    .flatMap((row): DeviceOption[] =>
      row.members?.length
        ? row.members.map(({ id, label }) => ({
            id,
            label: id === row.deviceId ? row.label : label,
            name: row.label,
          }))
        : row.deviceId
          ? [{ id: row.deviceId, label: row.label }]
          : [],
    )
    .sort((a, b) => a.label.localeCompare(b.label));
}

export function ScopedActivityPage({ householdId }: { householdId: string }) {
  usePageHeader({ title: "DNS log" });
  return (
    <HouseholdRuntime householdId={householdId}>
      <div className="mx-auto w-full max-w-7xl">
        <ActivityViews home={householdId} scoped>
          <DnsLogView scoped />
        </ActivityViews>
      </div>
    </HouseholdRuntime>
  );
}

export function ScopedActivityRoute() {
  const { householdId = "" } = useParams();
  return <ScopedActivityPage householdId={householdId} />;
}
