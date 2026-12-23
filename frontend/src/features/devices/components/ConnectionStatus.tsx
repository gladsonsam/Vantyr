import type { NetworkConnectionKind } from "@/api/types";
import type { ConnectionState } from "@/features/devices/lib/deviceModel";
import { cn } from "@/lib/utils";

const TONE: Record<ConnectionState, { text: string; label: string }> = {
  connected: { text: "text-success", label: "Connected" },
  stale: { text: "text-warning", label: "Not reporting" },
  none: { text: "text-muted-foreground", label: "Not connected" },
};
/** An agent stops reporting whenever its computer is off, which is nothing to warn about. */
const AGENT_OFF = { text: "text-muted-foreground", label: "Offline" };

/** One connection's state as a coloured word (no pill). */
export function ConnectionStatus({
  kind,
  state,
}: {
  kind: NetworkConnectionKind;
  state: ConnectionState;
}) {
  const tone = kind === "agent" && state === "stale" ? AGENT_OFF : TONE[state];
  return <span className={cn("text-sm font-medium", tone.text)}>{tone.label}</span>;
}
