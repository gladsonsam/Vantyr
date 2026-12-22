import { createContext, useContext } from "react";

export interface WakeTarget {
  id: string;
  name: string;
}

interface WakeValue {
  /** Sends the wake signal and reports how it goes in one toast. */
  wake: (target: WakeTarget, opts?: { broadcast: string; port: number }) => Promise<void>;
  /** Devices that were sent the signal and have not come online yet. */
  waking: readonly WakeTarget[];
}

export const WakeContext = createContext<WakeValue | null>(null);

export function useWake(): WakeValue {
  const value = useContext(WakeContext);
  if (!value) throw new Error("useWake must be used inside WakeProvider");
  return value;
}
