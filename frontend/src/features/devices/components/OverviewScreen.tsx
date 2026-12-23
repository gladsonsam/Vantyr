import { Button } from "@vantyr/ui/components/button";
import type { Agent, AgentLiveStatus } from "@/api/types";
import { useAgents } from "@/app/providers/useAgents";
import { useSession } from "@/app/providers/useSession";
import { AppIcon } from "@/components/common/AppIcon";
import { formatLastSeen } from "@/features/agent-detail/lib/agentStatus";
import { useResolvedAgentInfo } from "@/features/agent-detail/useResolvedAgentInfo";
import { useDevicePicture, type DevicePicture } from "@/features/devices/lib/devicePicture";
import { hasValue } from "@/features/fleet/lib/fleetUtils";
import { windowParts } from "@/features/fleet/lib/windowParts";
import { ScreenTab } from "@/features/remote/components/ScreenTab";
import { cn } from "@/lib/utils";
import { DeviceStill } from "./DeviceStill";

interface Props {
  agent: Agent;
  /** Online, or only out of reach for a moment. */
  present: boolean;
  canOperate: boolean;
  reviewing: boolean;
  onShowLive: () => void;
}

/** The device's screen: live and ready to control while it is on, its last picture while it is off. */
export function OverviewScreen(props: Props) {
  const { agent, canOperate } = props;
  const picture = useDevicePicture(agent.id, { online: agent.online, canView: canOperate });
  if (props.present) return <OnlineScreen {...props} picture={picture} />;
  if (!picture || props.reviewing) return null;
  return <LastScreen agent={agent} picture={picture} />;
}

/** The header has the Wake button, so this only shows what was there. */
function LastScreen({ agent, picture }: { agent: Agent; picture: DevicePicture }) {
  return (
    <section
      aria-label="Last screen"
      data-shared="screen"
      className="relative aspect-video max-h-[60svh] w-full overflow-hidden rounded-xl bg-[#0a0b0d] ring-1 ring-border/70"
    >
      <DeviceStill
        picture={picture}
        name={agent.name}
        dimmed
        className="bg-[#0a0b0d] object-contain"
      />
      <div className="absolute inset-x-0 bottom-0 bg-linear-to-t from-black/85 to-transparent p-3 pt-14 text-sm text-white sm:p-4 sm:pt-16">
        Last screen, {formatLastSeen(new Date(picture.at).toISOString())}
      </div>
    </section>
  );
}

/** Steps aside while someone reviews history; out of sight it neither streams, plays sound nor holds control. */
function OnlineScreen({
  agent,
  reviewing,
  onShowLive,
  picture,
}: Props & { picture: DevicePicture | null }) {
  const { user } = useSession();
  const { agentInfo, liveStatus, send } = useAgents();
  const { resolvedInfo } = useResolvedAgentInfo(agent.id, agentInfo[agent.id] ?? null);
  return (
    <div>
      {reviewing ? (
        <div className="flex justify-end">
          <Button variant="outline" size="sm" onClick={onShowLive}>
            Show live screen
          </Button>
        </div>
      ) : null}
      <section
        aria-label="Screen"
        inert={reviewing}
        className={cn(
          "grid transition-[grid-template-rows,opacity] duration-200 ease-settle",
          reviewing ? "grid-rows-[0fr] opacity-0" : "grid-rows-[1fr]",
        )}
      >
        <div className="min-h-0 overflow-hidden">
          <ScreenTab
            key={`${agent.id}:${user?.id ?? "unverified"}`}
            agentId={agent.id}
            sendWsMessage={send}
            dashboardRole={user?.role ?? null}
            streamActive={!reviewing}
            online={agent.online}
            agentInfo={resolvedInfo}
            still={picture ? { picture, name: agent.name } : undefined}
            inFront={<InFront agentId={agent.id} front={liveStatus[agent.id]} />}
          />
        </div>
      </section>
    </div>
  );
}

/** The app being used right now, beside the controls. */
function InFront({ agentId, front }: { agentId: string; front: AgentLiveStatus | undefined }) {
  if (!front?.app && !front?.window) return null;
  const { app, title } = windowParts({ lastWindow: front.window ?? "", liveStatus: front });
  return (
    <span className="flex min-w-0 items-center gap-2 text-sm">
      <AppIcon agentId={agentId} exeName={front.app} size={18} />
      <span className="shrink-0 font-medium text-foreground">{app}</span>
      {hasValue(title) ? <span className="min-w-0 truncate">{title}</span> : null}
    </span>
  );
}
