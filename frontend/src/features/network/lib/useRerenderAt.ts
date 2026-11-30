import { useEffect, useRef, useState } from "react";

/**
 * Re-renders once the next of `times` (ISO timestamps) has passed, then schedules the one after it, so
 * something that depends on the clock (a request expiring) is shown without any other change arriving.
 * `onElapsed` runs each time one passes, for example to fetch the final evidence.
 */
export function useRerenderAt(times: (string | null | undefined)[], onElapsed?: () => void) {
  const [tick, setTick] = useState(0);
  const elapsed = useRef(onElapsed);
  useEffect(() => {
    elapsed.current = onElapsed;
  });
  const key = times.filter((t): t is string => !!t).join("|");
  useEffect(() => {
    const now = Date.now();
    const next = key
      .split("|")
      .map((t) => Date.parse(t))
      .filter((t) => Number.isFinite(t) && t > now)
      .sort((a, b) => a - b)[0];
    if (next === undefined) return;
    const timer = setTimeout(
      () => {
        setTick((n) => n + 1);
        elapsed.current?.();
      },
      Math.min(next - now + 250, 2 ** 31 - 1),
    );
    return () => clearTimeout(timer);
  }, [key, tick]);
}
