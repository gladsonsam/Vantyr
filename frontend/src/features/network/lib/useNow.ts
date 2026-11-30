import { useEffect, useSyncExternalStore } from "react";

/**
 * A clock for things that expire (approvals, verified sign-ins). It is an external store, so a component
 * never calls `Date.now()` while rendering and never freezes the time at mount: it refreshes when a
 * component subscribes, every 15 seconds while anything is subscribed, and exactly when the next of the
 * given ISO times passes. A time already in the past is skipped for scheduling but still reads as past
 * through the refreshed clock. The browser clock is advisory: the server is the authority on whether
 * anything is still usable.
 */
let current = Date.now();
const listeners = new Set<() => void>();
let interval: ReturnType<typeof setInterval> | null = null;

function refresh() {
  current = Date.now();
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  refresh();
  interval ??= setInterval(refresh, 15_000);
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0 && interval !== null) {
      clearInterval(interval);
      interval = null;
    }
  };
}

export function useNow(times: (string | null | undefined)[] = []): number {
  const now = useSyncExternalStore(
    subscribe,
    () => current,
    () => current,
  );
  const key = times.filter((t): t is string => !!t).join("|");
  useEffect(() => {
    // Whenever the watched times change (new data, a different selection) look at the clock again.
    refresh();
    const at = key
      .split("|")
      .map((t) => Date.parse(t))
      .filter((t) => Number.isFinite(t) && t > Date.now())
      .sort((a, b) => a - b)[0];
    if (at === undefined) return;
    const timer = setTimeout(refresh, Math.min(at - Date.now() + 250, 2 ** 31 - 1));
    return () => clearTimeout(timer);
  }, [key]);
  return now;
}
