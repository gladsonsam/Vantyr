/**
 * - `starting`: connecting, or connected and waiting for the shell's first output.
 * - `silent`: connected, but the shell never said anything.
 * - `ended`: the shell exited. `dropped`: the connection was lost. `refused`: it never opened.
 */
export type TerminalPhase = "starting" | "live" | "silent" | "ended" | "dropped" | "refused";

/** What went wrong or came to an end; nothing while all is well. */
export const TERMINAL_NOTICE: Partial<Record<TerminalPhase, string>> = {
  silent: "The shell isn’t answering",
  ended: "Session ended",
  dropped: "Connection lost",
  refused: "Couldn’t open a terminal. It may be turned off for this device.",
};

/** A new shell only starts when asked for; losing the connection never opens another by itself. */
export function canRestart(phase: TerminalPhase): boolean {
  return phase !== "starting" && phase !== "live";
}
