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
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { Button } from "@vantyr/ui/components/button";
import {
  useFleetPreferenceScope,
  useFleetPreferences,
} from "@/features/fleet/lib/fleetPreferences";
import type { TabKey } from "@/features/agent-detail/lib/agentTabNav";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { useWake } from "@/features/devices/wake/useWake";
import { useFleetActions } from "@/features/fleet/hooks/useFleetActions";
import { deviceHrefForAgent } from "@/features/devices/lib/agentHref";
import { openDevice, preloadDevicePages } from "@/features/devices/lib/deviceTransition";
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
    liveOff,
    loadFailed,
    retry,
    refresh,
  } = useAgents();
  const fleetActions = useFleetActions();
  const { wake } = useWake();
  const { rows: deviceRows, partialError } = useDeviceRows();
  // Devices that connect without an agent share the grid with the agent devices.
  const agentless = deviceRows.filter((row) => row.origin === "household" && row.agentId === null);
  const loadingAgents = !initialized;
  const [addAgentOpen, setAddAgentOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  const queryClient = useQueryClient();
  const refreshDevices = async () => {
    await Promise.all([refresh(), queryClient.invalidateQueries({ queryKey: ["network"] })]);
  };
  const isAdmin = currentUser?.role === "admin";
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
  useEffect(preloadDevicePages, []);
  const canOperate = currentUser?.role !== "viewer";

  // The status tabs and the sidebar badge already carry the counts.
  usePageHeader({
    title: "Devices",
  });

  // Opening a device shows its Overview; the quick actions open a tool in its Agent tab.
  const openAgent = (agentId: string, tab?: TabKey, scroll?: boolean) => {
    const href = tab
      ? deviceHrefForAgent(agentId, deviceRows, {
          search: `?tab=${tab}${scroll ? "&scroll=activity" : ""}`,
        })
      : deviceHrefForAgent(agentId, deviceRows);
    if (href) openDevice(agentId, () => navigate(href));
  };

  return (
    <>
      <PageActions>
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
      {partialError && (
        <ActionNotice
          tone="warning"
          title="Some network devices may be missing"
          action={<RetryButton onClick={() => void refreshDevices()} />}
        />
      )}
      {isAdmin && <Approvals onApproved={() => void refresh()} />}
      {initialized && liveOff ? <LiveOff failed={loadFailed} onRetry={() => void retry()} /> : null}
      {!initialized && loadFailed ? (
        <LoadFailedCard
          message="Couldn’t load your devices"
          detail="The server didn’t answer."
          onRetry={() => void retry()}
        />
      ) : (
        <FleetOverview
          preferenceScope={preferenceScope}
          agents={agents}
          liveStatus={liveStatus}
          agentInfo={agentInfo}
          agentInfoReceivedAtMs={agentInfoReceivedAtMs}
          loadingAgents={loadingAgents}
          otherDevices={agentless}
          onSelectAgent={openAgent}
          onRefresh={refreshDevices}
          onBatchWake={(ids) => {
            for (const id of ids) void wake({ id, name: agents[id]?.name ?? "the device" });
          }}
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
      )}
      <AddAgentModal visible={addAgentOpen} onDismiss={() => setAddAgentOpen(false)} />
    </>
  );
}

/** Devices that asked to join and wait for a yes. */
function Approvals({ onApproved }: { onApproved: () => void }) {
  const queryClient = useQueryClient();
  const { data, isError } = useQuery(enrollmentQueries.claims());
  const reload = () => queryClient.invalidateQueries({ queryKey: enrollmentKeys.claims() });
  if (isError)
    return (
      <ActionNotice
        title="Couldn’t check for devices waiting for approval"
        action={<RetryButton onClick={() => void reload()} />}
      />
    );
  return (
    <PendingApprovalsCard
      claims={data?.claims ?? NO_CLAIMS}
      onApprove={async (claim: PendingAgentClaim, agentName: string) => {
        await api.approveAgentEnrollmentClaim(claim.id, { agent_name: agentName });
        await reload();
        onApproved();
      }}
      onReject={async (claim: PendingAgentClaim) => {
        await api.rejectAgentEnrollmentClaim(claim.id);
        await reload();
      }}
    />
  );
}

/** The devices are on screen, but no longer change by themselves. */
function LiveOff({ failed, onRetry }: { failed: boolean; onRetry: () => void }) {
  if (failed)
    return (
      <ActionNotice
        tone="warning"
        title="Can’t reach the server"
        action={<RetryButton onClick={onRetry} />}
      >
        This is what it last reported.
      </ActionNotice>
    );
  return (
    <p role="status" className="-my-4 text-sm text-muted-foreground">
      Live updates are off. Refreshing every 30 seconds.
    </p>
  );
}
