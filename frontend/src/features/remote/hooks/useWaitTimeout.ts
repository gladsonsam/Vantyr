import { useEffect, useState } from "react";

/** Whether waiting has gone on for longer than `ms`; a new scope starts a new wait. */
export function useWaitTimeout(scope: string, waiting: boolean, ms: number): boolean {
  const [wait, setWait] = useState({ scope, timedOut: false });
  if (wait.scope !== scope) setWait({ scope, timedOut: false });
  useEffect(() => {
    if (!waiting) return;
    const timer = window.setTimeout(() => setWait({ scope, timedOut: true }), ms);
    return () => window.clearTimeout(timer);
  }, [scope, waiting, ms]);
  return waiting && wait.scope === scope && wait.timedOut;
}
