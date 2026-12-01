import { useLayoutEffect, type RefObject } from "react";

/** Events and animation frames read the latest committed props, never a replayed render. */
export function useCommittedRef<T>(ref: RefObject<T>, value: T): void {
  useLayoutEffect(() => {
    ref.current = value;
  }, [ref, value]);
}
