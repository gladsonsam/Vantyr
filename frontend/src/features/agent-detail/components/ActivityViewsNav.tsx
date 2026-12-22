import { Tabs } from "@vantyr/ui/components/tabs";
import { SectionTabs } from "@/components/common/SectionTabs";
import {
  ACTIVITY_VIEWS,
  AGENT_TAB_META,
  type TabKey,
} from "@/features/agent-detail/lib/agentTabNav";

const VIEWS = ACTIVITY_VIEWS.map((id) => ({ id, label: AGENT_TAB_META[id].label }));

/**
 * The views of a device's history (Timeline, Websites, Apps…). Every other tool is one entry in the
 * sidebar and has nothing to choose here, so this renders nothing. It scrolls sideways on a phone.
 */
export function ActivityViewsNav({
  activeTab,
  onTabChange,
}: {
  activeTab: TabKey;
  onTabChange: (tab: TabKey) => void;
}) {
  if (!ACTIVITY_VIEWS.includes(activeTab)) return null;
  return (
    <Tabs value={activeTab} onValueChange={(next) => onTabChange(next as TabKey)}>
      <SectionTabs label="Activity views" items={VIEWS} active={activeTab} />
    </Tabs>
  );
}
