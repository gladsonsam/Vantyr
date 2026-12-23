import { useContext, useMemo, type ReactNode } from "react";
import { createHttpRuntime } from "./httpRuntime";
import { NetworkRuntimeContext, unavailableRuntime } from "./NetworkRuntimeSource";

/**
 * Supplies the server-backed runtime (DNS events and statistics) for one household. When something
 * above already supplied a runtime (the demo environment), that one is kept.
 */
export function HouseholdRuntime({
  householdId,
  children,
}: {
  householdId: string;
  children: ReactNode;
}) {
  const inherited = useContext(NetworkRuntimeContext);
  const http = useMemo(() => createHttpRuntime(householdId), [householdId]);
  if (inherited !== unavailableRuntime) return <>{children}</>;
  return <NetworkRuntimeContext.Provider value={http}>{children}</NetworkRuntimeContext.Provider>;
}
