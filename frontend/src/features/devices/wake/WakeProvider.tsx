import { useCallback, useEffect, useEffectEvent, useMemo, useState, type ReactNode } from "react";
import { api, errorText } from "@/api";
import { notify } from "@/app/providers/notifications";
import { useAgents } from "@/app/providers/useAgents";
import { WakeDialog } from "./WakeDialog";
import { WakeContext, type WakeTarget } from "./useWake";

/** A computer that has not connected by now probably did not get the signal. */
const WAKE_TIMEOUT_MS = 2 * 60_000;

const toastId = (id: string) => `wake-${id}`;

/**
 * Wake on LAN is one click: the signal goes out with the usual settings, and a single toast follows
 * the device until it is online. The network settings are only offered when that did not work.
 */
export function WakeProvider({ children }: { children: ReactNode }) {
  const { agents } = useAgents();
  const [waking, setWaking] = useState<readonly WakeTarget[]>([]);
  const [options, setOptions] = useState<WakeTarget | null>(null);

  const stop = useCallback(
    (id: string) => setWaking((prev) => prev.filter((target) => target.id !== id)),
    [],
  );

  const wake = useCallback(
    async (target: WakeTarget, opts?: { broadcast: string; port: number }) => {
      const id = toastId(target.id);
      setWaking((prev) => [...prev.filter((other) => other.id !== target.id), target]);
      notify.loading(`Waking ${target.name}`, "This can take a minute.", { id });
      try {
        await api.wakeAgent(target.id, opts);
      } catch (error) {
        stop(target.id);
        notify.error(`Couldn’t wake ${target.name}`, errorText(error), { id });
      }
    },
    [stop],
  );

  const value = useMemo(() => ({ wake, waking }), [wake, waking]);

  return (
    <WakeContext.Provider value={value}>
      {children}
      {waking.map((target) => (
        <WakeWatch
          key={target.id}
          target={target}
          online={agents[target.id]?.online ?? false}
          onDone={stop}
          onOptions={setOptions}
        />
      ))}
      <WakeDialog
        open={options !== null}
        onOpenChange={(open) => {
          if (!open) setOptions(null);
        }}
        onSend={async (opts) => {
          if (options) await wake(options, opts);
        }}
      />
    </WakeContext.Provider>
  );
}

/** Follows one device after the signal, until it connects or takes too long. */
function WakeWatch({
  target,
  online,
  onDone,
  onOptions,
}: {
  target: WakeTarget;
  online: boolean;
  onDone: (id: string) => void;
  onOptions: (target: WakeTarget) => void;
}) {
  useEffect(() => {
    if (!online) return;
    notify.success(`${target.name} is online`, undefined, { id: toastId(target.id) });
    onDone(target.id);
  }, [online, target, onDone]);

  const giveUp = useEffectEvent(() => {
    notify.warning(
      `${target.name} didn’t wake up`,
      "Check that Wake on LAN is turned on for it. If it’s on another network, send the signal there.",
      {
        id: toastId(target.id),
        timeout: 0,
        action: { label: "Wake options", onClick: () => onOptions(target) },
      },
    );
    onDone(target.id);
  });

  // A new target object means the signal was sent again, so the wait starts over.
  useEffect(() => {
    const timer = setTimeout(() => giveUp(), WAKE_TIMEOUT_MS);
    return () => clearTimeout(timer);
  }, [target]);

  return null;
}
