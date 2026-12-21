import {
  Popover,
  PopoverTrigger,
  PopoverContent,
} from "@vantyr/ui/components/popover";
import { WakeDialog } from "@/components/common/WakeDialog";
import { useState, useEffect } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { Plus } from "lucide-react";
import { api } from "@/api";
import { enrollmentKeys, enrollmentQueries } from "@/api/queries/enrollment";
import type { PendingAgentClaim } from "@/features/enrollment/PendingApprovalsCard";
import { AddAgentModal } from "@/features/enrollment/AddAgentModal";
import { PageActions } from "@/app/shell/AppShell";
import { RefreshButton } from "@/components/common/RefreshButton";
import { FleetOverview } from "@/features/fleet/components/FleetOverview";
import { PendingApprovalsCard } from "@/features/enrollment/PendingApprovalsCard";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import {
  useFleetPreferenceScope,
  useFleetPreferences,
} from "@/features/fleet/lib/fleetPreferences";
import type { TabKey } from "@/features/agent-detail/lib/agentTabNav";
import { cn } from "@/lib/utils";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { useFleetActions } from "@/features/fleet/hooks/useFleetActions";
import { deviceHrefForAgent } from "@/features/devices/lib/agentHref";
import { useDeviceRows } from "@/features/devices/hooks/useDeviceRows";

const NO_CLAIMS: PendingAgentClaim[] = [];

export function OverviewPage() {
  const navigate = useNavigate();
  const { user: currentUser } = useSession();
  const {
    agents,
    liveStatus,
    agentInfo,
    agentInfoReceivedAtMs,
    initialized,
    refresh,
  } = useAgents();
  const fleetActions = useFleetActions();
  const [wakeIds, setWakeIds] = useState<string[]>([]);
  const { rows: deviceRows, hasHousehold, partialError } = useDeviceRows();
  // Devices that connect without an agent share the grid with the agent devices.
  const agentless = deviceRows.filter(
    (row) => row.origin === "household" && row.agentId === null,
  );
  const loadingAgents = !initialized;
  const [addAgentOpen, setAddAgentOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  const queryClient = useQueryClient();
  const refreshDevices = async () => {
    await Promise.all([
      refresh(),
      queryClient.invalidateQueries({ queryKey: ["network"] }),
    ]);
  };
  const isAdmin = currentUser?.role === "admin";
  const claimsQuery = useQuery({
    ...enrollmentQueries.claims(),
    enabled: isAdmin,
  });
  const enrollClaims: PendingAgentClaim[] = claimsQuery.isError
    ? NO_CLAIMS
    : (claimsQuery.data?.claims ?? NO_CLAIMS);
  const enrollClaimsLoading = claimsQuery.isFetching;
  const preferenceScope = useFleetPreferenceScope();
  const [preferences, updatePreferences] = useFleetPreferences(preferenceScope);
  // Drop favorites for devices that no longer exist.
  useEffect(() => {
    if (!loadingAgents && preferences.favorites.some((id) => !agents[id])) {
      updatePreferences((previous) => ({
        ...previous,
        favorites: previous.favorites.filter((id) => Boolean(agents[id])),
      }));
    }
  }, [agents, loadingAgents, preferences.favorites, updatePreferences]);
  const canOperate = currentUser?.role !== "viewer";

  const loadEnrollmentClaims = async () => {
    if (!isAdmin) return;
    await queryClient.invalidateQueries({ queryKey: enrollmentKeys.claims() });
  };

  const approveEnrollmentClaim = async (
    claim: PendingAgentClaim,
    agentName: string,
  ) => {
    if (!isAdmin) return;
    await api.approveAgentEnrollmentClaim(claim.id, { agent_name: agentName });
    await loadEnrollmentClaims();
    void refresh();
  };

  const rejectEnrollmentClaim = async (claim: PendingAgentClaim) => {
    if (!isAdmin) return;
    await api.rejectAgentEnrollmentClaim(claim.id);
    await loadEnrollmentClaims();
  };

  // The status tabs and the sidebar badge already carry the counts.
  usePageHeader({
    title: "Devices",
    description: "Every device and the ways it connects to Vantyr.",
  });

  // Opening a device shows its Overview; the quick actions open a tool in its Agent tab.
  const openAgent = (agentId: string, tab?: TabKey, scroll?: boolean) => {
    const href = tab
      ? deviceHrefForAgent(agentId, deviceRows, {
          search: `?tab=${tab}${scroll ? "&scroll=activity" : ""}`,
        })
      : deviceHrefForAgent(agentId, deviceRows);
    if (href) navigate(href);
  };

  return (
    <>
      <PageActions>
        {(hasHousehold || partialError) && (
          <Popover>
            <PopoverTrigger render={<Button variant="outline" />}>
              <span
                className={cn(
                  "size-2 rounded-full",
                  partialError ? "bg-warning" : "bg-success",
                )}
                aria-hidden="true"
              />
              Network
            </PopoverTrigger>
            <PopoverContent className="w-80">
              <Alert role="status">
                <AlertDescription>
                  {partialError
                    ? "Some network data could not be loaded. The device list may be incomplete."
                    : "Agent, router and DNS sources are available."}
                </AlertDescription>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => void refreshDevices()}
                >
                  Refresh sources
                </Button>
              </Alert>
            </PopoverContent>
          </Popover>
        )}
        {isAdmin && (
          <Button onClick={() => setAddAgentOpen(true)}>
            <Plus /> Enroll agent
          </Button>
        )}
        <RefreshButton
          label="Refresh devices"
          loading={refreshing}
          onClick={() => {
            setRefreshing(true);
            void refreshDevices().finally(() => setRefreshing(false));
          }}
        />
      </PageActions>
      {isAdmin && claimsQuery.isError && (
        <Alert variant="destructive">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>Couldn't check for devices waiting for approval.</span>
            <Button
              variant="outline"
              size="sm"
              onClick={() => void loadEnrollmentClaims()}
            >
              Try again
            </Button>
          </AlertDescription>
        </Alert>
      )}
      {isAdmin && (
        <PendingApprovalsCard
          claims={enrollClaims}
          loading={enrollClaimsLoading}
          onRefresh={loadEnrollmentClaims}
          onApprove={approveEnrollmentClaim}
          onReject={rejectEnrollmentClaim}
        />
      )}
      <FleetOverview
        preferenceScope={preferenceScope}
        agents={agents}
        liveStatus={liveStatus}
        agentInfo={agentInfo}
        agentInfoReceivedAtMs={agentInfoReceivedAtMs}
        loadingAgents={loadingAgents}
        otherDevices={agentless}
        onSelectAgent={openAgent}
        onOpenScreen={(agentId) => openAgent(agentId, "live")}
        onRefresh={refreshDevices}
        onBatchWake={setWakeIds}
        onBulkScript={() => {}}
        onBulkAddToGroup={isAdmin ? () => {} : undefined}
        onBatchLock={fleetActions.lock}
        onBatchRestart={fleetActions.restart}
        onBatchShutdown={fleetActions.shutdown}
        canOperate={canOperate}
        onAddAgent={isAdmin ? () => setAddAgentOpen(true) : undefined}
        onDeleteAgents={
          isAdmin
            ? async (ids) => {
                await api.deleteAgents(ids);
              }
            : undefined
        }
      />
      <WakeDialog
        open={wakeIds.length > 0}
        onOpenChange={(open) => {
          if (!open) setWakeIds([]);
        }}
        onSend={(opts) => fleetActions.wake(wakeIds, opts)}
      />
      <AddAgentModal
        visible={addAgentOpen}
        onDismiss={() => setAddAgentOpen(false)}
      />
    </>
  );
}
