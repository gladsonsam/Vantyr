import { useState } from "react";
import { usePrefetchQuery } from "@tanstack/react-query";
import type { OsKind } from "@/components/common/OsBadge";
import { Button } from "@vantyr/ui/components/button";
import { Tabs, TabsContent } from "@vantyr/ui/components/tabs";
import { SectionTabs } from "@/components/common/SectionTabs";
import { SectionCard } from "@/components/common/SectionCard";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { agentQueries } from "@/api/queries/agents";
import { settingsQueries } from "@/api/queries/settings";
import type { DashboardRole } from "@/api/types";
import { AgentRecallSettings } from "@/features/recall/components/AgentRecallSettings";
import { AgentGroupsCard } from "./AgentGroupsCard";
import { AgentIconCard } from "./AgentIconCard";
import { AgentModuleSettings } from "./AgentModuleSettings";
import { AgentReplacementSettings } from "./AgentReplacementSettings";
import { AgentRetentionCard } from "./AgentRetentionCard";
import { AgentAutoUpdateCard, AgentUpdateCard } from "./AgentUpdateCards";

interface Props {
  agentId: string;
  agentName: string;
  agentOnline: boolean;
  agentVersion: string | null;
  os: OsKind;
  isAdmin?: boolean;
  dashboardRole?: DashboardRole | null;
  onOpenAgentGroups?: () => void;
  /** Admin only: shows the danger zone under General. */
  onDeleteAgent?: () => void;
}

/**
 * Per-computer settings (Settings tab on an agent). Each card
 * loads and saves its own setting (prefetched here); cards are keyed by agent so messages never
 * carry over to another device.
 */
export function AgentSettingsTab({
  agentId,
  agentName,
  agentOnline,
  agentVersion,
  os,
  isAdmin = false,
  dashboardRole = null,
  onOpenAgentGroups,
  onDeleteAgent,
}: Props) {
  // Backend: icon PUT and update-now = operator+; retention and the auto-update override = admin-only.
  const canOperate = dashboardRole !== "viewer";
  // Warm the cards' settings so switching sections shows them without a spinner.
  usePrefetchQuery(agentQueries.icon(agentId));
  usePrefetchQuery(settingsQueries.agentRetention(agentId));
  usePrefetchQuery(settingsQueries.agentAutoUpdate(agentId));

  // What is changed most comes first; the icon and deleting the device are rare, so they are last.
  const sections = [
    ...(canOperate ? [{ id: "modules", label: "Modules" }] : []),
    { id: "recall", label: "Recall" },
    { id: "retention", label: "Retention" },
    { id: "updates", label: "Updates" },
    ...(isAdmin ? [{ id: "groups", label: "Groups" }] : []),
    { id: "general", label: "General" },
  ];
  // Controlled, so a role change that removes the open section (Modules for a viewer) falls back to the first one.
  const [chosen, setChosen] = useState<string | null>(null);
  const section = (sections.find((candidate) => candidate.id === chosen) ?? sections[0]).id;

  return (
    <Tabs value={section} onValueChange={(next) => setChosen(String(next))} className="gap-5">
      <SectionTabs label="Agent settings sections" items={sections} active={section} />

      <div className="w-full min-w-0 max-w-5xl">
        {canOperate && (
          <TabsContent value="modules">
            <AgentModuleSettings agentId={agentId} canOperate={canOperate} />
          </TabsContent>
        )}

        <TabsContent value="general">
          <div className="flex flex-col gap-6">
            <AgentIconCard
              key={`icon-${agentId}`}
              agentId={agentId}
              agentName={agentName}
              canOperate={canOperate}
            />
            {isAdmin && (
              <SectionCard rows label="Move or delete">
                <AgentReplacementSettings key={agentId} agentId={agentId} agentName={agentName} />
                {onDeleteAgent && (
                  <SettingsRow label="Delete this device and its history" layout="switch">
                    <Button variant="destructive" size="sm" onClick={onDeleteAgent}>
                      Delete
                    </Button>
                  </SettingsRow>
                )}
              </SectionCard>
            )}
          </div>
        </TabsContent>

        {isAdmin && (
          <TabsContent value="groups">
            <AgentGroupsCard
              key={agentId}
              agentId={agentId}
              onOpenAgentGroups={onOpenAgentGroups}
            />
          </TabsContent>
        )}

        <TabsContent value="retention">
          <AgentRetentionCard key={agentId} agentId={agentId} isAdmin={isAdmin} />
        </TabsContent>

        <TabsContent value="recall">
          <AgentRecallSettings agentId={agentId} isAdmin={isAdmin} canOperate={canOperate} />
        </TabsContent>

        <TabsContent value="updates">
          <div className="flex flex-col gap-6">
            <AgentUpdateCard
              key={`update-${agentId}`}
              agentId={agentId}
              agentOnline={agentOnline}
              agentVersion={agentVersion}
              os={os}
              canOperate={canOperate}
            />
            <AgentAutoUpdateCard
              key={`auto-update-${agentId}`}
              agentId={agentId}
              isAdmin={isAdmin}
            />
          </div>
        </TabsContent>
      </div>
    </Tabs>
  );
}
