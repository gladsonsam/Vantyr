import { useState } from "react";
import { Server } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { networkKeys, useGatewayStatuses } from "@/api/queries/network";
import { EmptyState } from "@/components/common/EmptyState";
import { SectionCard } from "@/components/common/SectionCard";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { PageLoading } from "@/features/network/components/PageLoading";
import { QueryError } from "@/features/network/components/QueryError";
import { LocalDnsSetup } from "@/features/network/overview/LocalDnsSetup";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { AddGatewayDialog } from "./AddGatewayDialog";
import { GatewayList } from "./GatewayList";
import { IssuedTokenDialog, type IssuedToken } from "./IssuedTokenDialog";

/** The DNS and proxy workers, and whether each one is keeping up. */
export function NetworkGatewaysPage() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const { statuses, isPending, isError, error } = useGatewayStatuses(household.id);
  const queryClient = useQueryClient();
  const [issued, setIssued] = useState<IssuedToken | null>(null);

  return (
    <div className="space-y-6">
      <SettingsPageHeader
        title="Gateways"
        actions={
          isAdmin && statuses.length > 0 ? (
            <>
              <LocalDnsSetup household={household.id} advanced />
              <AddGatewayDialog household={household.id} onIssued={setIssued} />
            </>
          ) : null
        }
      />
      {isPending ? (
        <PageLoading />
      ) : isError ? (
        <QueryError
          title="Gateways"
          error={error}
          scope="network_admin"
          onRetry={() =>
            void queryClient.invalidateQueries({ queryKey: networkKeys.gatewaysRoot(household.id) })
          }
        />
      ) : statuses.length === 0 ? (
        <EmptyState
          title="No gateways yet"
          icon={<Server />}
          iconVariant="icon"
          action={
            isAdmin ? <AddGatewayDialog household={household.id} onIssued={setIssued} /> : null
          }
        />
      ) : (
        <SectionCard rows label="Gateways">
          <GatewayList household={household.id} statuses={statuses} />
        </SectionCard>
      )}
      <IssuedTokenDialog issued={issued} onClose={() => setIssued(null)} />
    </div>
  );
}
