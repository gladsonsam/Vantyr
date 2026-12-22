import { useCallback, useEffect, useRef, useState } from "react";
import { useWsBus, useWsEvent } from "@/app/providers/useWsEvent";
import { cachedFolder, isFresh, rememberFolder } from "./folderCache";

export interface FileItem {
  name: string;
  is_dir: boolean;
  size: number;
}

/** A device answers in well under a second; past this the request or its answer was lost. */
const LISTING_TIMEOUT_MS = 8_000;
/** A folder fetched this recently (say, because the pointer rested on it) is shown without asking again. */
const FRESH_MS = 4_000;

const NO_ITEMS: FileItem[] = [];

/**
 * The folder being looked at. A folder seen before shows at once and refreshes behind itself; a
 * request always ends in a listing or an error, never in an endless wait.
 */
export function useFolderListing({
  agentId,
  sendWsMessage,
  enabled,
}: {
  agentId: string;
  sendWsMessage: (msg: unknown) => void;
  enabled: boolean;
}) {
  // An empty path means wherever the device starts (usually Documents); the answer names it.
  const [path, setPath] = useState(() => cachedFolder(agentId, "")?.path ?? "");
  const [items, setItems] = useState(() => cachedFolder(agentId, "")?.items ?? NO_ITEMS);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState<string | null>(null);
  const waiting = useRef<{ path: string; timer: ReturnType<typeof setTimeout> } | null>(null);
  const bus = useWsBus();

  const settle = useCallback((failure: string | null) => {
    if (waiting.current) clearTimeout(waiting.current.timer);
    waiting.current = null;
    setLoading(false);
    setError(failure);
  }, []);

  const ask = useCallback(
    (wanted: string) =>
      sendWsMessage({
        type: "control",
        agent_id: agentId,
        cmd: wanted ? { type: "ListDir", path: wanted } : { type: "ListDir" },
      }),
    [agentId, sendWsMessage],
  );

  const load = useCallback(
    (wanted: string) => {
      if (!enabled) return;
      if (waiting.current) clearTimeout(waiting.current.timer);
      waiting.current = {
        path: wanted,
        timer: setTimeout(() => settle("The device didn’t answer"), LISTING_TIMEOUT_MS),
      };
      setLoading(true);
      setError(null);
      ask(wanted);
    },
    [ask, enabled, settle],
  );

  // The first listing, and again when a device that was away comes back.
  const pathRef = useRef(path);
  useEffect(() => {
    load(pathRef.current);
    return () => {
      if (waiting.current) clearTimeout(waiting.current.timer);
    };
  }, [load]);

  // Anything sent while the live connection was down is lost, so ask again once it is up.
  useEffect(
    () =>
      bus.subscribeStatus((status) => {
        if (status === "connected" && waiting.current) load(waiting.current.path);
      }),
    [bus, load],
  );

  const show = (nextPath: string, nextItems: FileItem[]) => {
    pathRef.current = nextPath;
    setPath(nextPath);
    setItems(nextItems);
  };

  useWsEvent(["dir_list", "command_rejected"], (event) => {
    if (event.agent_id !== agentId) return;
    if (event.event === "command_rejected") {
      if (event.cmd_type === "ListDir" && waiting.current)
        settle(event.error ?? "The device refused");
      return;
    }
    const answered = event.data?.path;
    if (typeof answered !== "string") return;
    const folder = { path: answered, items: event.data?.items ?? NO_ITEMS, at: Date.now() };
    const wanted = waiting.current?.path;
    const landing = wanted === "";
    if (!event.data?.error) rememberFolder(agentId, folder, landing);
    // Anything else was fetched ahead of time and only belongs in the cache.
    if (!landing && answered.toLowerCase() !== wanted?.toLowerCase()) return;
    show(answered, folder.items);
    settle(event.data?.error ?? null);
  });

  return {
    path,
    items,
    loading,
    error,
    open: (next: string) => {
      const known = cachedFolder(agentId, next);
      show(next, known?.items ?? NO_ITEMS);
      if (isFresh(known, FRESH_MS)) settle(null);
      else load(next);
    },
    reload: () => load(pathRef.current),
    /** Fetches a folder that is about to be opened. */
    prefetch: (next: string) => {
      if (enabled && !isFresh(cachedFolder(agentId, next), FRESH_MS)) ask(next);
    },
  };
}
