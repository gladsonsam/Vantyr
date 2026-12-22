import { useContext, useMemo } from "react";
import { Navigate, useParams } from "react-router-dom";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { createHttpRuntime } from "@/features/network/runtime/httpRuntime";
import {
  NetworkRuntimeContext,
  unavailableRuntime,
} from "@/features/network/runtime/NetworkRuntimeSource";
import { ProxyHistoryPage } from "./ProxyHistoryPage";

/** `/network/proxy/requests` showed the same page as Web requests in the side nav; its links still work. */
export function ProxyHistoryRoute() {
  return <Navigate to="/network/web-requests" replace />;
}

/**
 * Read-only Web requests for one household, addressed by the id in the URL and outside the
 * administrator-only Network shell. It calls only the proxy history and counts reads, never households
 * or inventory, so a person with just the Network events permission can use it.
 */
export function ScopedProxyHistoryRoute() {
  const { householdId = "" } = useParams();
  usePageHeader({ title: "Web requests" });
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
