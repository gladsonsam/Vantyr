import { useEffect, useRef } from "react";
import { Tabs, TabsList, TabsTrigger } from "@vantyr/ui/components/tabs";
import { scrollSelectedIntoView } from "@/features/agent-detail/lib/scrollSelectedIntoView";
import {
  AGENT_SECTION_META,
  AGENT_SECTION_SUBTABS,
  AGENT_TAB_META,
  agentSectionFromTabKey,
  type TabKey,
} from "@/features/agent-detail/lib/agentTabNav";

/** Same calm active pill as Settings → Modules: a muted fill, foreground text and a green icon. */
const SECTION_TAB_CLASS =
  "flex-none gap-1.5 px-3 text-[13px] data-active:bg-muted data-active:text-foreground dark:data-active:bg-muted dark:data-active:text-foreground data-active:[&_svg]:text-primary";

interface AgentSectionNavProps {
  activeTab: TabKey;
  onTabChange: (tab: TabKey) => void;
}

/**
 * The flat second level of the device workspace: the tools inside the open section (Activity,
 * Monitor, Manage). A section with a single tool (Live, Settings) has nothing to choose, so it
 * renders nothing. It scrolls sideways instead of widening the page when the tools do not fit.
 */
export function AgentSectionNav({
  activeTab,
  onTabChange,
}: AgentSectionNavProps) {
  const section = agentSectionFromTabKey(activeTab);
  const tools = AGENT_SECTION_SUBTABS[section];
  const navRef = useRef<HTMLElement>(null);
  // Keep the selected tool inside its own scroller (narrow phones) without moving the page.
  useEffect(() => scrollSelectedIntoView(navRef.current), [activeTab]);
  if (tools.length < 2) return null;
  return (
    <nav
      ref={navRef}
      aria-label={`${AGENT_SECTION_META[section].label} tools`}
      className="min-w-0"
    >
      <Tabs
        value={activeTab}
        onValueChange={(next) => onTabChange(next as TabKey)}
      >
        <TabsList
          aria-label={`${AGENT_SECTION_META[section].label} tools`}
          className="h-9 border border-border/70 bg-card/55"
        >
          {tools.map((tab) => {
            const meta = AGENT_TAB_META[tab];
            const Icon = meta.icon;
            return (
              <TabsTrigger key={tab} value={tab} className={SECTION_TAB_CLASS}>
                <Icon size={13} aria-hidden="true" />
                <span>{meta.label}</span>
              </TabsTrigger>
            );
          })}
        </TabsList>
      </Tabs>
    </nav>
  );
}
