import { useEffect, useState } from "react";

/** `active`, but for no longer than `ms` at a time. */
export function useAtMost(active: boolean, ms: number): boolean {
  const [over, setOver] = useState(false);
  if (!active && over) setOver(false);
  useEffect(() => {
    if (!active) return;
    const timer = window.setTimeout(() => setOver(true), ms);
    return () => window.clearTimeout(timer);
  }, [active, ms]);
  return active && !over;
}

/** How long a device may be out of reach before the page treats it as gone. */
export const RECONNECT_GRACE_MS = 6000;

/** `online`, without the moments in which the device only reconnects. */
export function useSteadyOnline(online: boolean): boolean {
  const [seen, setSeen] = useState(online);
  if (online && !seen) setSeen(true);
  const reconnecting = useAtMost(seen && !online, RECONNECT_GRACE_MS);
  return online || reconnecting;
}
