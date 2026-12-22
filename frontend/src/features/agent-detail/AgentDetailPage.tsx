import { notifyAgentRemoved } from "@/api/agentEvents";
import { useCallback, useState } from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import { Spinner } from "@vantyr/ui/components/spinner";
import type { Agent, AgentInfo, DashboardRole } from "@/api/types";
import type { TabKey } from "@/features/agent-detail/lib/agentTabNav";
import { api } from "@/api";
import { AgentDetailTabContent } from "@/features/agent-detail/components/AgentDetailTabContent";
import { ActivityViewsNav } from "@/features/agent-detail/components/ActivityViewsNav";
import { useAgentActivitySessions } from "@/features/activity/useAgentActivitySessions";
import { useResolvedAgentInfo } from "./useResolvedAgentInfo";
import { ErrorBoundary } from "@/components/common/ErrorBoundary";

interface AgentDetailPageProps {
  agent: Agent;
  agentInfo: AgentInfo | null;
  sendWsMessage: (msg: unknown) => void;
  onNotifyInfo: (header: string, content?: string) => void;
  onNotifyError: (header: string, content?: string) => void;
  activeTab: TabKey;
  onTabChange: (tab: TabKey) => void;
  /** Where to go once the agent has been deleted. */
  onBackToOverview?: () => void;
  highlightTimestamp?: string | null;
  isAdmin?: boolean;
  onOpenAgentGroups?: () => void;
  dashboardRole?: DashboardRole | null;
}

/**
 * The tools of one device. The sidebar (`DeviceSidebarNav`) picks the tool and the device header
 * (`DeviceLayout`) owns identity and power; this page shows the tool itself.
 */
export function AgentDetailPage({
  agent,
  agentInfo,
  sendWsMessage,
  onNotifyInfo,
  onNotifyError,
  activeTab,
  onTabChange,
  onBackToOverview,
  highlightTimestamp,
  isAdmin = false,
  onOpenAgentGroups,
  dashboardRole = null,
}: AgentDetailPageProps) {
  const [timelineHighlight, setTimelineHighlight] = useState<string | null>(null);
  const [confirmDeleteAgent, setConfirmDeleteAgent] = useState(false);
  const [deletingAgent, setDeletingAgent] = useState(false);
  const { resolvedInfo } = useResolvedAgentInfo(agent.id, agentInfo);
  const { sessions, loading, loadingMore, hasMoreOlder, loadMoreOlderActivity, loadActivityData } =
    useAgentActivitySessions(agent.id, activeTab);

  const effectiveHighlightTimestamp = timelineHighlight ?? highlightTimestamp ?? null;

  const deleteThisAgent = useCallback(() => {
    setDeletingAgent(true);
    void api
      .deleteAgents([agent.id])
      .then(() => {
        notifyAgentRemoved(agent.id);
        setConfirmDeleteAgent(false);
        onNotifyInfo("Agent deleted", agent.name);
        onBackToOverview?.();
      })
      .catch((e: unknown) => {
        onNotifyError("Delete failed", String((e as { message?: string })?.message ?? e));
      })
      .finally(() => setDeletingAgent(false));
  }, [agent.id, agent.name, onBackToOverview, onNotifyError, onNotifyInfo]);

  return (
    <div className="flex min-w-0 flex-col gap-4">
      <ActivityViewsNav activeTab={activeTab} onTabChange={onTabChange} />
      <ErrorBoundary resetKey={activeTab} label={`tab:${activeTab}`}>
        <AgentDetailTabContent
          tab={activeTab}
          agent={agent}
          dashboardRole={dashboardRole}
          sendWsMessage={sendWsMessage}
          onNotifyInfo={onNotifyInfo}
          onNotifyError={onNotifyError}
          isAdmin={isAdmin}
          onOpenAgentGroups={onOpenAgentGroups}
          onDeleteAgent={isAdmin ? () => setConfirmDeleteAgent(true) : undefined}
          resolvedInfo={resolvedInfo}
          sessions={sessions}
          activityLoading={loading}
          activityLoadingMore={loadingMore}
          activityHasMoreOlder={hasMoreOlder}
          onLoadMoreActivity={loadMoreOlderActivity}
          onRefreshActivity={loadActivityData}
          highlightTimestamp={effectiveHighlightTimestamp}
          onViewTimelineFromAlerts={(timestamp) => {
            setTimelineHighlight(timestamp);
            onTabChange("activity");
          }}
        />
      </ErrorBoundary>

      <AlertDialog open={confirmDeleteAgent} onOpenChange={setConfirmDeleteAgent}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {agent.name}?</AlertDialogTitle>
            <AlertDialogDescription>
              Its history goes too. This can't be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={deletingAgent}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={deletingAgent}
              onClick={deleteThisAgent}
            >
              {deletingAgent && <Spinner />} Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
