import { useQuery } from "@tanstack/react-query";
import { useSearchParams } from "react-router-dom";
import { SectionTabs } from "@/components/common/SectionTabs";
import { Tabs, TabsContent } from "@vantyr/ui/components/tabs";
import { agentQueries } from "@/api/queries/agents";
import { groupQueries } from "@/api/queries/groups";
import type { Agent, AgentGroup } from "@/api/types";
import { AlertRulesTab } from "./AlertRulesTab";
import { AppBlockingTab } from "./AppBlockingTab";
import { InternetAccessTab } from "./InternetAccessTab";
import { ScheduledScriptsTab } from "./ScheduledScriptsTab";
import { EventsGlobalTab } from "./EventsGlobalTab";

type RulesTabId =
  "alert-rules" | "app-blocking" | "internet-access" | "scheduled-scripts" | "events";

// The ids are the `?tab=` values saved links use; only the labels are free to change.
const RULE_TABS: { id: RulesTabId; label: string }[] = [
  { id: "alert-rules", label: "Alerts" },
  { id: "app-blocking", label: "App blocking" },
  { id: "internet-access", label: "Internet" },
  { id: "scheduled-scripts", label: "Scripts" },
  { id: "events", label: "Events" },
];

const NO_GROUPS: AgentGroup[] = [];
const NO_AGENTS: Agent[] = [];

const toGroups = (d: { groups: AgentGroup[] }) => d.groups ?? NO_GROUPS;
const toAgents = (d: { agents: Agent[] }) => d.agents ?? NO_AGENTS;

function parseRulesTab(v: string | null): RulesTabId {
  return RULE_TABS.some((t) => t.id === v) ? (v as RulesTabId) : "alert-rules";
}

export function RulesPage() {
  const [searchParams, setSearchParams] = useSearchParams();
  const activeTab = parseRulesTab(searchParams.get("tab"));

  const setTab = (id: RulesTabId) => {
    setSearchParams(
      (prev) => {
        const n = new URLSearchParams(prev);
        n.set("tab", id);
        return n;
      },
      { replace: true },
    );
  };

  // Scope pickers and scope labels; a failed load just leaves them empty.
  const groups = useQuery({ ...groupQueries.list(), select: toGroups }).data ?? NO_GROUPS;
  const agents = useQuery({ ...agentQueries.overview(), select: toAgents }).data ?? NO_AGENTS;

  return (
    <Tabs
      value={activeTab}
      onValueChange={(value) => setTab(value as RulesTabId)}
      className="gap-4"
    >
      <SectionTabs label="Rules sections" items={RULE_TABS} active={activeTab} />
      <TabsContent value="alert-rules">
        <AlertRulesTab groups={groups} agents={agents} />
      </TabsContent>
      <TabsContent value="app-blocking">
        <AppBlockingTab groups={groups} agents={agents} />
      </TabsContent>
      <TabsContent value="internet-access">
        <InternetAccessTab groups={groups} agents={agents} />
      </TabsContent>
      <TabsContent value="scheduled-scripts">
        <ScheduledScriptsTab groups={groups} agents={agents} />
      </TabsContent>
      <TabsContent value="events">
        <EventsGlobalTab />
      </TabsContent>
    </Tabs>
  );
}
