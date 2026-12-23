import { ActionNotice } from "@/components/common/ActionNotice";
import { useRef, useState } from "react";
import { Link } from "react-router-dom";
import { Settings } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { AgentVitals } from "@/features/agent-detail/components/AgentVitals";
import { useDeviceModuleGrants } from "@/features/agent-settings/useDeviceModuleGrants";
import { useAgentActivitySessions } from "@/features/activity/useAgentActivitySessions";
import { useSteadyOnline } from "@/features/remote/hooks/useAtMost";
import { useStaggerIn } from "@/lib/motion";
import { OverviewDnsStats } from "./OverviewStats";
import { OverviewHistory } from "./OverviewHistory";
import { OverviewScreen } from "./OverviewScreen";

interface Props {
  agentId: string;
  base: string;
  dnsDeviceId: string | null;
}

export function OverviewAgent(props: Props) {
  return <AgentOverviewContent key={props.agentId} {...props} />;
}

function AgentOverviewContent({ agentId, base, dnsDeviceId }: Props) {
  const { user } = useSession();
  const { agents } = useAgents();
  const agent = agents[agentId];
  const activity = useAgentActivitySessions(agentId, "activity");
  const [reviewing, setReviewing] = useState(false);
  const canOperate = user?.role === "operator" || user?.role === "admin";
  const present = useSteadyOnline(Boolean(agent?.online));
  const grants = useDeviceModuleGrants(agentId, canOperate && Boolean(agent?.online));
  const sections = useRef<HTMLDivElement>(null);
  useStaggerIn(sections, { withPage: true });
  if (!agent) return null;

  return (
    <div ref={sections} className="space-y-6">
      {grants.noneGranted ? <ModulesNotice name={agent.name} base={base} /> : null}
      {/* The screen arrives with the page change itself; the rest follows it in. */}
      <div data-still className="empty:hidden">
        <OverviewScreen
          agent={agent}
          present={present}
          canOperate={canOperate}
          reviewing={reviewing}
          onShowLive={() => setReviewing(false)}
        />
      </div>
      {present ? <AgentVitals agentId={agentId} base={base} /> : null}
      <OverviewHistory
        agentId={agentId}
        base={base}
        online={present}
        sessions={activity.sessions}
        loading={activity.loading}
        onReview={() => setReviewing(true)}
        hasMore={activity.hasMoreOlder}
        loadingMore={activity.loadingMore}
        onLoadMore={activity.loadMoreOlderActivity}
      />
      {dnsDeviceId ? <OverviewDnsStats deviceId={dnsDeviceId} /> : null}
    </div>
  );
}

function ModulesNotice({ name, base }: { name: string; base: string }) {
  return (
    <ActionNotice
      tone="info"
      icon={<Settings aria-hidden="true" />}
      title="Nothing is turned on yet"
      action={
        <Button
          variant="outline"
          size="sm"
          nativeButton={false}
          render={<Link to={`${base}/agent?tab=settings`} />}
        >
          Choose modules
        </Button>
      }
    >
      Turn modules on for {name} to see its screen and activity.
    </ActionNotice>
  );
}
