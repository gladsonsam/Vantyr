import { useState } from "react";
import { Link } from "react-router-dom";
import { AppWindow, ArrowUpRight, MousePointerClick, RefreshCw, Settings } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { AppIcon } from "@/components/common/AppIcon";
import { AgentVitals } from "@/features/agent-detail/components/AgentVitals";
import { useResolvedAgentInfo } from "@/features/agent-detail/useResolvedAgentInfo";
import { useDeviceModuleGrants } from "@/features/agent-settings/useDeviceModuleGrants";
import { formatLastSeen, statusFor } from "@/features/agent-detail/lib/agentStatus";
import { useAgentActivitySessions } from "@/features/activity/useAgentActivitySessions";
import {
  LiveScreenPreview,
  type LiveScreenPreviewState,
} from "@/features/remote/components/LiveScreenPreview";
import { prettyAppLabel } from "@/lib/appNames";
import { OverviewCard } from "./OverviewCard";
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
  const { agents, agentInfo, liveStatus } = useAgents();
  const agent = agents[agentId];
  const live = liveStatus[agentId];
  const { resolvedInfo } = useResolvedAgentInfo(agentId, agentInfo[agentId] ?? null);
  const activity = useAgentActivitySessions(agentId, "activity");
  const [screen, setScreen] = useState<LiveScreenPreviewState>({
    status: "connecting",
    message: null,
  });
  const [attempt, setAttempt] = useState(0);
  const [reviewing, setReviewing] = useState(false);
  const canOperate = user?.role === "operator" || user?.role === "admin";
  const grants = useDeviceModuleGrants(agentId, canOperate && Boolean(agent?.online));
  if (!agent) return null;
  const online = agent.online;
  const showStage = online && screen.status !== "unavailable";
  const app = live?.app ? prettyAppLabel({ exeName: live.app }) : "";
  const status = statusFor(agent, live);
  const liveHref = `${base}/agent?tab=live`;

  return (
    <div className="space-y-6">
      {grants.noneGranted ? (
        <Alert>
          <Settings aria-hidden="true" />
          <AlertTitle>Nothing is turned on yet</AlertTitle>
          <AlertDescription className="flex flex-wrap items-center justify-between gap-3">
            <span>Turn modules on for {agent.name} to start seeing its screen and activity.</span>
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
      ) : null}
      {/* Beside the live screen when there is one; otherwise the vitals take the full row. */}
      <div
        className={
          showStage && !reviewing
            ? "grid gap-6 lg:grid-cols-[minmax(0,1.7fr)_minmax(15rem,1fr)] lg:items-start"
            : "space-y-6"
        }
      >
        {online ? (
          <section className={reviewing ? "space-y-3" : ""}>
            {reviewing ? (
              <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
                <span className="text-muted-foreground">
                  {screen.status === "live" ? "Live screen available" : screen.message}
                </span>
                <Button variant="outline" size="sm" onClick={() => setReviewing(false)}>
                  Show live screen
                </Button>
              </div>
            ) : null}
            <div
              className={showStage && !reviewing ? "" : "h-0 overflow-hidden"}
              aria-hidden={!showStage || reviewing}
            >
              <OverviewCard
                title="Live screen"
                action={
                  <div className="flex flex-wrap items-center gap-3">
                    <span className="text-sm text-muted-foreground" role="status">
                      {screen.status === "live" ? "Live" : "Connecting…"}
                    </span>
                    {canOperate ? (
                      <Button
                        variant="outline"
                        size="sm"
                        nativeButton={false}
                        className="max-sm:hidden"
                        tabIndex={showStage && !reviewing ? undefined : -1}
                        render={
                          <Link to={liveHref} tabIndex={showStage && !reviewing ? undefined : -1} />
                        }
                      >
                        <MousePointerClick aria-hidden="true" /> Take control
                      </Button>
                    ) : null}
                    <Button
                      size="sm"
                      nativeButton={false}
                      tabIndex={showStage && !reviewing ? undefined : -1}
                      render={
                        <Link to={liveHref} tabIndex={showStage && !reviewing ? undefined : -1} />
                      }
                    >
                      Open live view <ArrowUpRight aria-hidden="true" />
                    </Button>
                  </div>
                }
              >
                <div className="relative aspect-video w-full overflow-hidden rounded-lg bg-muted">
                  <LiveScreenPreview
                    key={attempt}
                    agentId={agentId}
                    online={online}
                    agentInfo={resolvedInfo}
                    dashboardRole={user?.role ?? null}
                    offline="Screen unavailable"
                    onStateChange={setScreen}
                  />
                </div>
                <div className="flex min-w-0 flex-wrap items-center gap-3 text-sm">
                  <AppIcon
                    agentId={agentId}
                    exeName={live?.app}
                    size={20}
                    fallback={
                      <AppWindow className="size-5 text-muted-foreground" aria-hidden="true" />
                    }
                  />
                  <span className="font-medium">{app || "No app reported"}</span>
                  {live?.window ? (
                    <span className="min-w-0 flex-1 truncate text-muted-foreground">
                      {live.window}
                    </span>
                  ) : null}
                  <span className="text-muted-foreground">
                    {status.status === "afk"
                      ? "Away"
                      : status.status === "active"
                        ? "Active"
                        : "Online"}
                  </span>
                </div>
              </OverviewCard>
            </div>
            {!showStage && !reviewing ? (
              <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
                <span className="text-muted-foreground" role="status">
                  {screen.message ?? "Live screen unavailable"}
                </span>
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
              </div>
            ) : null}
          </section>
        ) : null}
        <AgentVitals
          agent={agent}
          info={resolvedInfo}
          liveStatus={live}
          base={base}
          stacked={showStage && !reviewing}
        />
      </div>
      <OverviewHistory
        agentId={agentId}
        base={base}
        online={online}
        sessions={activity.sessions}
        loading={activity.loading}
        lastSeen={formatLastSeen(agent.last_seen)}
        onReview={() => setReviewing(true)}
        hasMore={activity.hasMoreOlder}
        loadingMore={activity.loadingMore}
        onLoadMore={activity.loadMoreOlderActivity}
      />
      {dnsDeviceId ? <OverviewDnsStats deviceId={dnsDeviceId} /> : null}
    </div>
  );
}
