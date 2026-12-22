import type { RemoteEnvironment } from "@/features/remote/hooks/useRemoteEnvironment";
import { openDemoTerminal } from "./demoTerminal";

/** The demo has no live agent: the terminal and the clipboard are simulated. */
export const demoRemoteEnvironment: RemoteEnvironment = {
  openTerminal: openDemoTerminal,
  clipboardNote: "Demo: clipboard is simulated.",
  clipboardSentMessage: "Sent to simulated clipboard.",
};

/** The recall screen's evidence is generated, and says so. */
export const demoRecallEvidenceNote = "Synthetic demo evidence. ";
