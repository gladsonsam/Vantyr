import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { AppWindow, ArrowUpRight, RefreshCw, Settings } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { AppIcon } from "@/components/common/AppIcon";
import { AgentVitals } from "@/features/agent-detail/components/AgentVitals";
import { useResolvedAgentInfo } from "@/features/agent-detail/useResolvedAgentInfo";
import { useDeviceModuleGrants } from "@/features/agent-settings/useDeviceModuleGrants";
import { useAgentActivitySessions } from "@/features/activity/useAgentActivitySessions";
import {
  LiveScreenPreview,
  type LiveScreenPreviewState,
} from "@/features/remote/components/LiveScreenPreview";
import { prettyAppLabel } from "@/lib/appNames";
import { OverviewDnsStats } from "./OverviewStats";
import { OverviewHistory } from "./OverviewHistory";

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
  const grants = useDeviceModuleGrants(agentId, canOperate && Boolean(agent?.online));
  if (!agent) return null;

  return (
    <div className="space-y-6">
      {grants.noneGranted ? <ModulesNotice name={agent.name} base={base} /> : null}
      {agent.online ? (
        <>
          <OverviewScreen
            agentId={agentId}
            base={base}
            canOperate={canOperate}
            reviewing={reviewing}
            onShowLive={() => setReviewing(false)}
          />
          <AgentVitals agentId={agentId} base={base} />
        </>
      ) : null}
      <OverviewHistory
        agentId={agentId}
        base={base}
        online={agent.online}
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
    <Alert>
      <Settings aria-hidden="true" />
      <AlertTitle>Nothing is turned on yet</AlertTitle>
      <AlertDescription className="flex flex-wrap items-center justify-between gap-3">
        <span>Turn modules on for {name} to start seeing its screen and activity.</span>
        <Button
          variant="outline"
          size="sm"
          nativeButton={false}
          render={<Link to={`${base}/agent?tab=settings`} />}
        >
          Open Settings → Modules
        </Button>
      </AlertDescription>
    </Alert>
  );
}

/** The live picture of an online device. It steps aside while someone reviews history, without disconnecting. */
function OverviewScreen({
  agentId,
  base,
  canOperate,
  reviewing,
  onShowLive,
}: {
  agentId: string;
  base: string;
  canOperate: boolean;
  reviewing: boolean;
  onShowLive: () => void;
}) {
  const { user } = useSession();
  const { agentInfo } = useAgents();
  const { resolvedInfo } = useResolvedAgentInfo(agentId, agentInfo[agentId] ?? null);
  const [screen, setScreen] = useState<LiveScreenPreviewState>({
    status: "connecting",
    message: null,
  });
  const [attempt, setAttempt] = useState(0);
  const available = screen.status !== "unavailable";
  const visible = available && !reviewing;

  return (
    <div className={reviewing ? "space-y-3" : ""}>
      {reviewing ? (
        <ScreenNotice
          message={screen.status === "live" ? "Live screen available" : screen.message}
          action={
            <Button variant="outline" size="sm" onClick={onShowLive}>
              Show live screen
            </Button>
          }
        />
      ) : null}
      <div className={visible ? "" : "h-0 overflow-hidden"} aria-hidden={!visible}>
        <section
          aria-label="Screen"
          className="overflow-hidden rounded-xl border border-border/70 bg-card/10"
        >
          {/* Capped so the figures below stay in sight on a laptop-sized window. */}
          <div className="relative aspect-video max-h-[60svh] w-full overflow-hidden bg-muted">
            <LiveScreenPreview
              key={attempt}
              agentId={agentId}
              online
              agentInfo={resolvedInfo}
              dashboardRole={user?.role ?? null}
              offline="Screen unavailable"
              onStateChange={setScreen}
            />
          </div>
          <ScreenBar
            agentId={agentId}
            to={`${base}/agent?tab=live`}
            label={canOperate ? "Control" : "Open"}
            tabIndex={visible ? undefined : -1}
          />
        </section>
      </div>
      {!available && !reviewing ? (
        <ScreenNotice
          message={screen.message ?? "Live screen unavailable"}
          action={
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                setScreen({ status: "connecting", message: null });
                setAttempt((n) => n + 1);
              }}
            >
              <RefreshCw aria-hidden="true" /> Retry
            </Button>
          }
        />
      ) : null}
    </div>
  );
}

function ScreenNotice({ message, action }: { message: string | null; action: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
      <span className="text-muted-foreground" role="status">
        {message}
      </span>
      {action}
    </div>
  );
}

/** What is in front on the device, and the way in to the full screen page. */
function ScreenBar({
  agentId,
  to,
  label,
  tabIndex,
}: {
  agentId: string;
  to: string;
  label: string;
  tabIndex: number | undefined;
}) {
  const live = useAgents().liveStatus[agentId];
  const app = live?.app ? prettyAppLabel({ exeName: live.app }) : "";
  return (
    <div className="flex items-center gap-3 px-4 py-3 text-sm sm:px-5">
      <AppIcon
        agentId={agentId}
        exeName={live?.app}
        size={20}
        fallback={<AppWindow className="size-5 text-muted-foreground" aria-hidden="true" />}
      />
      <div className="flex min-w-0 flex-1 gap-3">
        <span className="shrink-0 font-medium">{app || "No app reported"}</span>
        {live?.window ? (
          <span className="min-w-0 truncate text-muted-foreground">{live.window}</span>
        ) : null}
      </div>
      <Button
        size="sm"
        nativeButton={false}
        tabIndex={tabIndex}
        render={<Link to={to} tabIndex={tabIndex} />}
      >
        {label} <ArrowUpRight aria-hidden="true" />
      </Button>
    </div>
  );
}
