import { useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  Info,
  Maximize2,
  Minimize2,
  RotateCw,
  SquareTerminal,
  WifiOff,
} from "lucide-react";
import { Alert, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import type { AgentInfo, DashboardRole } from "@/api/types";
import { EmptyState } from "@/components/common/EmptyState";
import { CapabilityNotice } from "@/features/agent-detail/components/CapabilityNotice";
import { capabilityAvailable } from "@/features/agent-detail/lib/agentCapabilities";
import { cn } from "@/lib/utils";
import { useFullscreen } from "../hooks/useFullscreen";
import { useTerminalSession } from "../hooks/useTerminalSession";
import { TERMINAL_BACKGROUND } from "../lib/terminalScreen";
import { canRestart, TERMINAL_NOTICE, type TerminalPhase } from "../lib/terminalStatus";

interface Props {
  agentId: string;
  agentOnline: boolean;
  agentInfo?: AgentInfo | null;
  dashboardRole?: DashboardRole | null;
}

/**
 * A shell on the device, started by opening this page. The server only allows it for operators and
 * while ALLOW_REMOTE_SCRIPT_EXECUTION is on.
 */
export function TerminalTab({ agentId, agentOnline, agentInfo, dashboardRole = null }: Props) {
  // Once open, it stays: a device that drops off shows a lost connection, not an empty page.
  const [opened, setOpened] = useState(agentOnline);
  if (agentOnline && !opened) setOpened(true);

  if (dashboardRole === "viewer") {
    return (
      <Alert>
        <Info />
        <AlertTitle>Operators only.</AlertTitle>
      </Alert>
    );
  }
  if (!opened) return <EmptyState title="Offline" icon={<WifiOff />} iconVariant="icon" />;
  if (!capabilityAvailable(agentInfo, "terminal")) {
    return <CapabilityNotice info={agentInfo} capability="terminal" title="Terminal unavailable" />;
  }
  return <TerminalWindow key={agentId} agentId={agentId} />;
}

function TerminalWindow({ agentId }: { agentId: string }) {
  const frame = useRef<HTMLElement>(null);
  const element = useRef<HTMLDivElement>(null);
  const { phase, restart, press } = useTerminalSession(element, agentId);
  const { fullscreen, pseudoFs, toggle } = useFullscreen(frame, true);
  const maximized = fullscreen || pseudoFs;
  const sizeLabel = maximized ? "Leave full screen" : "Full screen";

  return (
    <section
      ref={frame}
      aria-label="Terminal"
      className={cn(
        "flex flex-col overflow-hidden",
        pseudoFs && "fixed inset-0 z-50",
        !maximized &&
          "h-[max(20rem,calc(100dvh-16rem))] rounded-xl border border-border/70 max-md:h-[max(20rem,calc(100dvh-24rem))]",
      )}
      style={{ background: TERMINAL_BACKGROUND }}
    >
      <div className="flex min-h-11 items-center gap-2 border-b border-border/50 bg-card py-1 pr-1.5 pl-4">
        <TerminalNotice phase={phase} />
        {canRestart(phase) ? (
          <Button variant="outline" size="sm" className="pointer-coarse:h-9" onClick={restart}>
            <RotateCw /> {phase === "ended" ? "New session" : "Reconnect"}
          </Button>
        ) : null}
        <Button
          variant="ghost"
          size="icon-sm"
          className="pointer-coarse:size-9"
          aria-label={sizeLabel}
          title={sizeLabel}
          onClick={() => toggle(() => undefined)}
        >
          {maximized ? <Minimize2 /> : <Maximize2 />}
        </Button>
      </div>
      <div className="min-h-0 flex-1 p-3">
        <div
          ref={element}
          role="group"
          aria-label="Remote terminal"
          className={cn("size-full overflow-hidden", canRestart(phase) && "opacity-60")}
        />
      </div>
      <TouchKeys onPress={press} />
    </section>
  );
}

function TerminalNotice({ phase }: { phase: TerminalPhase }) {
  const notice = TERMINAL_NOTICE[phase];
  return (
    <p role="status" className="flex min-w-0 flex-1 items-center gap-2.5 text-sm">
      {phase === "starting" ? (
        <Spinner className="size-4 shrink-0" />
      ) : (
        <SquareTerminal
          aria-hidden="true"
          className={cn(
            "size-4 shrink-0",
            phase === "live"
              ? "text-success"
              : phase === "ended"
                ? "text-muted-foreground"
                : "text-warning",
          )}
        />
      )}
      <span className={cn("min-w-0 truncate", !notice && "sr-only")} title={notice}>
        {notice ?? (phase === "live" ? "Connected" : "Starting")}
      </span>
    </p>
  );
}

const TOUCH_KEYS = [
  { label: "Esc", keys: "\x1b" },
  { label: "Tab", keys: "\t" },
  { label: "Ctrl C", keys: "\x03" },
  { label: "Previous command", keys: "\x1b[A", icon: ArrowUp },
  { label: "Next command", keys: "\x1b[B", icon: ArrowDown },
];

/** The keys an on-screen keyboard does not have. */
function TouchKeys({ onPress }: { onPress: (keys: string) => void }) {
  return (
    <div className="hidden gap-1.5 border-t border-border/50 bg-card p-1.5 pointer-coarse:flex">
      {TOUCH_KEYS.map(({ label, keys, icon: Icon }) => (
        <Button
          key={label}
          variant="outline"
          className="h-10 flex-1 px-0"
          aria-label={label}
          onClick={() => onPress(keys)}
        >
          {Icon ? <Icon /> : label}
        </Button>
      ))}
    </div>
  );
}
