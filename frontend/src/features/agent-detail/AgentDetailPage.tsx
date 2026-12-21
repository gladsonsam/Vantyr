import { notifyAgentRemoved } from "@/api/agentEvents";
import { useCallback, useEffect, useState } from "react";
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
import { Alert, AlertTitle } from "@vantyr/ui/components/alert";
import { Spinner } from "@vantyr/ui/components/spinner";
import type { Agent, AgentInfo, AgentLiveStatus, DashboardRole } from "@/api/types";
import { AGENT_TAB_META, type TabKey } from "@/features/agent-detail/lib/agentTabNav";
import { api } from "@/api";
import { AgentDetailTabContent } from "@/features/agent-detail/components/AgentDetailTabContent";
import { AgentSectionNav } from "@/features/agent-detail/components/AgentSectionNav";
import { ScreenTab } from "@/features/remote/components/ScreenTab";
import { useAgentActivitySessions } from "@/features/activity/useAgentActivitySessions";
import { useResolvedAgentInfo } from "./useResolvedAgentInfo";
import { ErrorBoundary } from "@/components/common/ErrorBoundary";

interface AgentDetailPageProps {
  agent: Agent;
  agentInfo: AgentInfo | null;
  liveStatus?: AgentLiveStatus;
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
  dashboardAccountId?: string | null;
}

/**
 * The tools of one device, inside the device workspace. The device header and its top tab bar
 * (`DeviceLayout`) own identity, power and navigation between sections; this page shows the flat
 * sub-tabs of the open section and then the tool itself. Live is the only tool that shows the
 * interactive desktop, and it shows nothing else.
 */
export function AgentDetailPage({
  agent,
  agentInfo,
  liveStatus,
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
  dashboardAccountId = null,
}: AgentDetailPageProps) {
  const [timelineHighlight, setTimelineHighlight] = useState<string | null>(null);
  const [confirmDeleteAgent, setConfirmDeleteAgent] = useState(false);
  const [deletingAgent, setDeletingAgent] = useState(false);
  const { resolvedInfo } = useResolvedAgentInfo(agent.id, agentInfo);
  const { sessions, loading, loadingMore, hasMoreOlder, loadMoreOlderActivity, loadActivityData } =
    useAgentActivitySessions(agent.id, activeTab);

  // The browser tab and history list name the agent and the tool, not just "Vantyr".
  const toolLabel = AGENT_TAB_META[activeTab].label;
  useEffect(() => {
    const previous = document.title;
    document.title = `${toolLabel} / ${agent.name} / Vantyr`;
    return () => {
      document.title = previous;
    };
  }, [agent.name, toolLabel]);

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
      <AgentSectionNav activeTab={activeTab} onTabChange={onTabChange} />
      <ErrorBoundary resetKey={activeTab} label={`tab:${activeTab}`}>
        {activeTab === "live" ? (
          <LiveDesktop
            agent={agent}
            dashboardAccountId={dashboardAccountId}
            dashboardRole={dashboardRole}
            sendWsMessage={sendWsMessage}
            resolvedInfo={resolvedInfo}
            liveStatus={liveStatus}
          />
        ) : (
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
        )}
      </ErrorBoundary>

      <AlertDialog open={confirmDeleteAgent} onOpenChange={setConfirmDeleteAgent}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {agent.name}?</AlertDialogTitle>
            <AlertDialogDescription>
              Removes the agent and its history. This can't be undone.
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

/** The full interactive desktop. Offline there is nothing to stream, so it says so instead. */
function LiveDesktop({
  agent,
  dashboardAccountId,
  dashboardRole,
  sendWsMessage,
  resolvedInfo,
  liveStatus,
}: {
  agent: Agent;
  dashboardAccountId: string | null;
  dashboardRole: DashboardRole | null;
  sendWsMessage: (msg: unknown) => void;
  resolvedInfo: AgentInfo | null;
  liveStatus: AgentLiveStatus | undefined;
}) {
  if (!agent.online)
    return (
      <Alert>
        <AlertTitle>{agent.name} is offline, so there is no screen to show.</AlertTitle>
      </Alert>
    );
  return (
    <div className="flex flex-col gap-3 [&>.screen-remote-panel]:flex-[0_0_auto]!">
      <ScreenTab
        key={`${agent.id}:${dashboardAccountId ?? "unverified"}`}
        embedded
        agentId={agent.id}
        sendWsMessage={sendWsMessage}
        dashboardRole={dashboardRole}
        streamActive={agent.online}
        online={agent.online}
        agentInfo={resolvedInfo}
        placeholderTitle={liveStatus?.window}
        placeholderSub={liveStatus?.app}
      />
    </div>
  );
}
