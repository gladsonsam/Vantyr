import { useEffect, useRef } from "react";
import { Tabs, TabsList, TabsTrigger } from "@vantyr/ui/components/tabs";
import { scrollSelectedIntoView } from "@/features/agent-detail/lib/scrollSelectedIntoView";
import {
  ACTIVITY_VIEWS,
  AGENT_TAB_META,
  type TabKey,
} from "@/features/agent-detail/lib/agentTabNav";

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
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => scrollSelectedIntoView(ref.current), [activeTab]);
  if (!ACTIVITY_VIEWS.includes(activeTab)) return null;
  return (
    <Tabs
      value={activeTab}
      onValueChange={(next) => onTabChange(next as TabKey)}
      className="min-w-0 border-b"
    >
      <div ref={ref} className="overflow-x-auto [scrollbar-width:none]">
        <TabsList variant="line" aria-label="Activity views" className="h-10">
          {ACTIVITY_VIEWS.map((tab) => (
            <TabsTrigger
              key={tab}
              value={tab}
              className="flex-none px-3.5 group-data-horizontal/tabs:after:bottom-0"
            >
              {AGENT_TAB_META[tab].label}
            </TabsTrigger>
          ))}
        </TabsList>
      </div>
    </Tabs>
  );
}
