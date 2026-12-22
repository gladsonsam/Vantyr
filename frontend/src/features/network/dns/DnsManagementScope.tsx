import type { ReactNode } from "react";
import { Spinner } from "@vantyr/ui/components/spinner";
import { useNetworkAdminQuery } from "@/features/network/access/useNetworkAdmin";
import { useNetworkRuntime } from "@/features/network/runtime/NetworkRuntimeSource";
import { DnsManagementProvider } from "./dnsManagementContext";

/** Gives administrators the saved DNS config and its editor; everyone else gets the page without it. */
export function DnsManagementScope({
  householdId,
  optional,
  quiet,
  children,
}: {
  householdId: string;
  optional?: boolean;
  quiet?: boolean;
  children: ReactNode;
}) {
  const access = useNetworkAdminQuery(householdId);
  const runtime = useNetworkRuntime();
  if (access.isPending)
    return (
      <div className="flex items-center gap-2 py-8 text-sm text-muted-foreground">
        <Spinner />
        Checking access…
      </div>
    );
  if (!access.isSuccess) return children;
  // Keyed by source and household so a draft, a conflict or a request never carries over.
  return (
    <DnsManagementProvider
      key={`${runtime.scope}:${householdId}`}
      householdId={householdId}
      optional={optional}
      quiet={quiet}
    >
      {children}
    </DnsManagementProvider>
  );
}
