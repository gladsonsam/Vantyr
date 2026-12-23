import { Navigate, useParams } from "react-router-dom";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { HouseholdRuntime } from "@/features/network/runtime/HouseholdRuntime";
import { ProxyHistoryPage } from "./ProxyHistoryPage";

/** `/network/proxy/requests` showed the same page as Web requests under Web protection; its links still work. */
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
  return (
    <HouseholdRuntime householdId={householdId}>
      <div className="mx-auto w-full max-w-5xl">
        <ProxyHistoryPage householdId={householdId} scoped />
      </div>
    </HouseholdRuntime>
  );
}
