import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { useRemoteEnvironment } from "./useRemoteEnvironment";
import type { TerminalLink } from "../lib/terminalLink";
import { mountTerminalScreen, type TerminalScreen } from "../lib/terminalScreen";
import { canRestart, type TerminalPhase } from "../lib/terminalStatus";

/** A shell prints its prompt within a second or two; well past that, it did not start. */
const FIRST_OUTPUT_MS = 12_000;

/** One emulator on screen, and the shell it is talking to. The emulator outlives a lost shell. */
export function useTerminalSession(element: RefObject<HTMLElement | null>, agentId: string) {
  const { openTerminal } = useRemoteEnvironment();
  const [phase, setPhase] = useState<TerminalPhase>("starting");
  const screen = useRef<TerminalScreen | null>(null);
  const link = useRef<TerminalLink | null>(null);
  const [attempt, setAttempt] = useState(0);
  const restart = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!element.current) return;
    const mounted = mountTerminalScreen(element.current);
    screen.current = mounted;
    return () => {
      screen.current = null;
      mounted.dispose();
    };
  }, [element]);

  useEffect(() => {
    const mounted = screen.current;
    if (!mounted) return;
    const { term } = mounted;
    let current: TerminalPhase = "starting";
    let opened = false;
    const enter = (next: TerminalPhase) => {
      current = next;
      setPhase(next);
    };
    const end = (next: TerminalPhase) => {
      // The first reason is the real one: a socket also closes after the shell has exited.
      if (current === "ended" || current === "refused") return;
      enter(next);
    };
    // A shell that died inside a full-screen program leaves its screen behind; go back to the log.
    if (attempt > 0) term.write("\x1b[?1049l\x1b[0m\x1b[?25h\r\n");
    enter("starting");
    const slow = setTimeout(() => {
      if (current === "starting") enter(opened ? "silent" : "refused");
    }, FIRST_OUTPUT_MS);

    const session = openTerminal(agentId, mounted.size(), {
      onOpen: () => {
        opened = true;
        term.focus();
      },
      onOutput: (bytes) => {
        if (current !== "live") enter("live");
        term.write(bytes);
      },
      onExit: () => end("ended"),
      onError: (message) => term.writeln(`\r\n\x1b[31m${message}\x1b[0m`),
      onClose: () => end(opened ? "dropped" : "refused"),
    });
    link.current = session;

    const typed = term.onData((data) => {
      if (!canRestart(current) || current === "silent") session.input(data);
      else if (data === "\r") restart();
    });
    const resized = term.onResize((size) => session.resize(size));
    return () => {
      clearTimeout(slow);
      typed.dispose();
      resized.dispose();
      session.close();
      link.current = null;
    };
  }, [agentId, attempt, openTerminal, restart]);

  const press = useCallback((keys: string) => {
    link.current?.input(keys);
    screen.current?.term.focus();
  }, []);

  return { phase, restart, press };
}
