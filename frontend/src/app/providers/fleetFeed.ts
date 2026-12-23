import { useCallback, useEffect, useEffectEvent, useRef, useState } from "react";
import type { WsStatus } from "@/api/types";

export interface FleetFeedState {
  /** The device list has arrived, over the socket or from a poll. */
  ready: boolean;
  /** Changes don't arrive on their own; the list is only as fresh as the last poll. */
  liveOff: boolean;
  /** The last request for the list failed and the socket isn't delivering either. */
  failed: boolean;
}

export const FEED_START: FleetFeedState = { ready: false, liveOff: false, failed: false };

const FIRST_POLL_MS = 2_000;
/** Reconnecting usually takes less; a short drop isn't worth a word. */
const LIVE_OFF_MS = 5_000;
const POLL_MS = 30_000;

/**
 * Decides when the device list counts as loaded. The socket's snapshot is the fast way; when it
 * stays away the list is requested instead, so a network that blocks WebSockets still gets a page.
 */
export function startFleetFeed(
  load: () => Promise<unknown>,
  report: (state: FleetFeedState) => void,
) {
  let state = FEED_START;
  let live = false;
  let stopped = false;
  let liveOffTimer: ReturnType<typeof setTimeout> | null = null;

  const update = (patch: Partial<FleetFeedState>) => {
    if (stopped) return;
    state = { ...state, ...patch };
    report(state);
  };
  const poll = async () => {
    try {
      await load();
      update({ ready: true, failed: false });
    } catch {
      if (!live) update({ failed: true });
    }
  };
  // Every failed reconnect reports a drop; only the first one starts the wait.
  const expectLive = () => {
    if (stopped || liveOffTimer !== null) return;
    liveOffTimer = setTimeout(() => update({ liveOff: true }), LIVE_OFF_MS);
  };

  report(state);
  const firstPoll = setTimeout(() => {
    if (!live) void poll();
  }, FIRST_POLL_MS);
  const polling = setInterval(() => void poll(), POLL_MS);
  expectLive();

  return {
    /** The socket delivered the list. */
    onSnapshot: () => {
      live = true;
      if (liveOffTimer !== null) clearTimeout(liveOffTimer);
      liveOffTimer = null;
      update({ ready: true, liveOff: false, failed: false });
    },
    onStatus: (status: WsStatus) => {
      if (status === "connected") return;
      live = false;
      expectLive();
    },
    retry: poll,
    stop: () => {
      stopped = true;
      clearTimeout(firstPoll);
      clearInterval(polling);
      if (liveOffTimer !== null) clearTimeout(liveOffTimer);
    },
  };
}

/** {@link startFleetFeed} for as long as someone is signed in. */
export function useFleetFeed(enabled: boolean, load: () => Promise<unknown>) {
  const [state, setState] = useState(FEED_START);
  const feed = useRef<ReturnType<typeof startFleetFeed> | null>(null);
  const request = useEffectEvent(load);
  useEffect(() => {
    if (!enabled) return;
    const started = startFleetFeed(() => request(), setState);
    feed.current = started;
    return () => {
      started.stop();
      feed.current = null;
    };
  }, [enabled]);
  const onSnapshot = useCallback(() => feed.current?.onSnapshot(), []);
  const onStatus = useCallback((status: WsStatus) => feed.current?.onStatus(status), []);
  const retry = useCallback(async () => feed.current?.retry(), []);
  return { ...(enabled ? state : FEED_START), onSnapshot, onStatus, retry };
}
