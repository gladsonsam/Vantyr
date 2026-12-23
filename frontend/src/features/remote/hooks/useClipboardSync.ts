import { useEffect, useMemo } from "react";
import { api } from "@/api";
import { ClipboardSync, writeBrowserClipboard } from "@/features/remote/lib/clipboardSync";

/**
 * One clipboard for this computer and the device while it is controlled. Null when the device or
 * its permissions do not allow that; pasted text is then typed instead.
 */
export function useClipboardSync(
  agentId: string,
  /** The control lease; null when not in control. */
  token: string | null,
  supported: boolean,
): ClipboardSync | null {
  const sync = useMemo(
    () =>
      supported && token
        ? new ClipboardSync({
            exchange: (request, signal) =>
              api.agentClipboard(agentId, { ...request, control_token: token }, signal),
            writeLocal: writeBrowserClipboard,
          })
        : null,
    [agentId, token, supported],
  );

  useEffect(() => {
    if (!sync) return;
    const stop = new AbortController();
    void sync.follow(stop.signal);
    const options = { signal: stop.signal, capture: true };
    const changed = () => sync.localChanged();
    const retry = () => void sync.retry();
    // Another program may copy something while this page is not in front.
    window.addEventListener("blur", changed, options);
    document.addEventListener("copy", changed, options);
    document.addEventListener("cut", changed, options);
    window.addEventListener("focus", retry, options);
    window.addEventListener("pointerup", retry, options);
    window.addEventListener("keyup", retry, options);
    return () => stop.abort();
  }, [sync]);

  return sync;
}
