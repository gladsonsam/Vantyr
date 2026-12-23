import { useState } from "react";
import { Link, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Ban, Server } from "lucide-react";
import { errorText } from "@/api";
import {
  networkQueries,
  toGatewayObservation,
  useGatewayMutations,
  type GatewayStatus,
} from "@/api/queries/network";
import { ActionNotice } from "@/components/common/ActionNotice";
import { EmptyState } from "@/components/common/EmptyState";
import { SectionCard } from "@/components/common/SectionCard";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { PageLoading } from "@/features/network/components/PageLoading";
import { QueryError } from "@/features/network/components/QueryError";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { SettingsPageHeader, SettingsRow } from "@/features/settings/components/SettingsLayout";
import { cn } from "@/lib/utils";
import { GatewayEnabledRow, RenameGatewayDialog } from "./GatewayControls";
import { GatewayCredentialsSection } from "./GatewayCredentialsSection";
import { GatewayPolicyRow } from "./GatewayPolicyRow";
import { GatewayReportsSection } from "./GatewayReportsSection";
import { GATEWAY_KIND_LABEL } from "./gatewayStatusLib";
import { HoldAction } from "./HoldAction";
import { IssuedTokenDialog, type IssuedToken } from "./IssuedTokenDialog";
import { useGatewayView } from "./useGatewayStatus";

/** One gateway: how it is doing, which policy it runs, its tokens and recent reports. */
export function GatewayDetailPage() {
  const { gatewayId = "" } = useParams();
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const gateways = useQuery(networkQueries.gateways(household.id));
  const reports = useQuery(networkQueries.gatewayReports(household.id, gatewayId, { limit: 1 }));
  const desired = useQuery(networkQueries.gatewayDesired(household.id, gatewayId));
  const { revoke } = useGatewayMutations(household.id);
  const [issued, setIssued] = useState<IssuedToken | null>(null);
  const [error, setError] = useState<string | null>(null);

  const back = (
    <Link
      to="/network/gateways"
      className="inline-flex items-center gap-1.5 text-sm text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50"
    >
      <ArrowLeft className="size-4" aria-hidden="true" /> Gateways
    </Link>
  );

  if (gateways.isPending) return <PageLoading />;
  if (gateways.isError) {
    return (
      <div className="space-y-6">
        {back}
        <QueryError
          title="Gateway"
          error={gateways.error}
          scope="network_admin"
          onRetry={() => void gateways.refetch()}
        />
      </div>
    );
  }
  const gateway = gateways.data.gateways.find((g) => g.id === gatewayId);
  if (!gateway) {
    return (
      <div className="space-y-6">
        {back}
        <EmptyState title="Gateway not found" icon={<Server />} iconVariant="icon" />
      </div>
    );
  }
  const newest = reports.data?.reports[0];
  const observation = newest ? toGatewayObservation(newest) : null;

  const revokeGateway = async () => {
    setError(null);
    try {
      await revoke.mutateAsync(gateway.id);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const status: GatewayStatus = { gateway, observation, desired: desired.data?.desired ?? null };
  const canChange = isAdmin && !gateway.revoked_at;

  return (
    <div className="space-y-6">
      {back}
      <SettingsPageHeader
        title={gateway.label}
        actions={
          isAdmin ? (
            <>
              <RenameGatewayDialog household={household.id} gateway={gateway} />
              {canChange ? (
                <HoldAction
                  icon={<Ban className="size-4" />}
                  ariaLabel={`Hold to revoke gateway ${gateway.label}`}
                  doneLabel="Revoked"
                  disabled={revoke.isPending}
                  onHold={() => void revokeGateway()}
                >
                  Hold to revoke
                </HoldAction>
              ) : null}
            </>
          ) : null
        }
      />
      {error ? <ActionNotice title="Couldn’t revoke the gateway">{error}</ActionNotice> : null}
      {gateway.revoked_at ? (
        <ActionNotice tone="info" title="This gateway was revoked for good">
          Add a new gateway to replace it.
        </ActionNotice>
      ) : null}
      <GatewayStatusCard household={household.id} status={status} canChange={canChange} />
      <GatewayCredentialsSection
        household={household.id}
        gateway={gateway}
        isAdmin={isAdmin}
        onIssued={setIssued}
      />
      <GatewayReportsSection household={household.id} gatewayId={gateway.id} />
      <IssuedTokenDialog issued={issued} onClose={() => setIssued(null)} />
    </div>
  );
}

function GatewayStatusCard({
  household,
  status,
  canChange,
}: {
  household: string;
  status: GatewayStatus;
  canChange: boolean;
}) {
  const { gateway } = status;
  const state = useGatewayView(household)(status);
  return (
    <SectionCard rows label="Status">
      <SettingsRow
        label={GATEWAY_KIND_LABEL[gateway.kind]}
        description={
          state?.lastSeen ? (
            <>
              Last seen <TimeAgo iso={state.lastSeen} />
            </>
          ) : undefined
        }
        error={state?.problem}
        layout="switch"
      >
        <span className={cn("text-sm font-medium", state?.tone)}>{state?.label}</span>
      </SettingsRow>
      <GatewayPolicyRow household={household} status={status} canAssign={canChange} />
      {canChange ? <GatewayEnabledRow household={household} gateway={gateway} /> : null}
    </SectionCard>
  );
}
