import { useContext, useMemo } from "react";
import { useHref, useParams } from "react-router-dom";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { createHttpRuntime } from "@/features/network/runtime/httpRuntime";
import {
  NetworkRuntimeContext,
  unavailableRuntime,
} from "@/features/network/runtime/NetworkRuntimeSource";
import { ProxyHistoryPage } from "./ProxyHistoryPage";

/** Proxy → Web requests for an administrator, inside the Network shell. */
export function ProxyHistoryRoute() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const href = useHref(`/network/proxy-requests/${household.id}`);
  return (
    <ProxyHistoryPage
      householdId={household.id}
      eventsLink={isAdmin ? new URL(href, window.location.origin).href : null}
    />
  );
}

/**
 * Read-only Web requests for one household, addressed by the id in the URL and outside the
 * administrator-only Network shell. It calls only the proxy history and counts reads, never households
 * or inventory, so a person with just the Network events permission can use it.
 */
export function ScopedProxyHistoryRoute() {
  const { householdId = "" } = useParams();
  usePageHeader({
    title: "Web requests",
    description: "Requests the proxy workers reported for this household.",
  });
  const inherited = useContext(NetworkRuntimeContext);
  const http = useMemo(() => createHttpRuntime(householdId), [householdId]);
  const runtime = inherited !== unavailableRuntime ? inherited : http;
  return (
    <NetworkRuntimeContext.Provider value={runtime}>
      <div className="mx-auto w-full max-w-5xl">
        <ProxyHistoryPage householdId={householdId} scoped />
      </div>
    </NetworkRuntimeContext.Provider>
  );
}
