import { useState, useSyncExternalStore } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/api";
import { recallQueries } from "@/api/queries/recall";

/** A still of a device's screen and when it was taken. */
export interface DevicePicture {
  src: string;
  at: number;
}

/** From this age a picture of a running device says when it was taken. */
const OLD_MS = 15 * 60_000;
const REFRESH_MS = 60_000;
const KEEP_MS = 2 * REFRESH_MS;
const STILL_WIDTH = 960;

/** The last picture seen of each device, so the next page starts with it instead of a black box. */
const lastSeen = new Map<string, DevicePicture>();

/**
 * Pictures whose file is gone from the server. Kept for the session, so a card asks for one once and
 * then shows what it can without it.
 */
let missing: ReadonlySet<string> = new Set();
const missingListeners = new Set<() => void>();

export function markPictureMissing(src: string) {
  if (missing.has(src)) return;
  missing = new Set(missing).add(src);
  for (const listener of missingListeners) listener();
}

function subscribeMissing(listener: () => void) {
  missingListeners.add(listener);
  return () => void missingListeners.delete(listener);
}

function still(source: HTMLCanvasElement | HTMLImageElement, width: number, height: number) {
  const canvas = document.createElement("canvas");
  canvas.width = Math.min(STILL_WIDTH, width);
  canvas.height = Math.round((canvas.width * height) / width);
  canvas.getContext("2d")?.drawImage(source, 0, 0, canvas.width, canvas.height);
  return canvas.toDataURL("image/jpeg", 0.75);
}

/** Keeps what `root` shows of the device's screen right now: the live frame, else its still. */
export function rememberPicture(agentId: string, root: ParentNode | null) {
  const stage = root?.querySelector('[data-shared="screen"]');
  if (!stage) return;
  const live = stage.hasAttribute("data-live") ? stage.querySelector("canvas") : null;
  const image = stage.querySelector<HTMLImageElement>("img[data-picture-at]");
  try {
    if (live) {
      lastSeen.set(agentId, { src: still(live, live.width, live.height), at: Date.now() });
    } else if (image?.complete && image.naturalWidth > 0) {
      const src = image.src.startsWith("data:")
        ? image.src
        : still(image, image.naturalWidth, image.naturalHeight);
      lastSeen.set(agentId, { src, at: Number(image.dataset.pictureAt) });
    }
  } catch {
    // Only a nicety: without it the next page starts from the Recall picture.
  }
}

/** Whether a picture of a running device may no longer match its screen. */
export const isOldPicture = (picture: DevicePicture, now: number) => now - picture.at > OLD_MS;

/**
 * The newest still of a device's screen: the one last on screen here, or its latest Recall capture.
 * Recall already has these, so asking never starts a live capture. It records nothing while nobody
 * is using the device, so the newest one can be hours old and still be what is on the screen.
 */
export function useDevicePicture(
  agentId: string,
  { online, canView }: { online: boolean; canView: boolean },
): DevicePicture | null {
  const [seen] = useState(() => lastSeen.get(agentId) ?? null);
  const devices = useQuery({ ...recallQueries.devices(), enabled: canView });
  const recorded = canView && (devices.data?.agent_ids.includes(agentId) ?? false);
  const latest = useQuery({
    ...recallQueries.latestFrame(agentId),
    enabled: recorded,
    refetchInterval: online ? REFRESH_MS : false,
  });

  const gone = useSyncExternalStore(subscribeMissing, () => missing);
  const frame = latest.data?.frame;
  const captured = frame ? Date.parse(frame.captured_at) : 0;
  if (!canView) return null;
  // The one already on screen stays a while: swapping it for a barely newer one only flickers.
  if (seen && captured - seen.at < KEEP_MS) return seen;
  if (!frame) return null;
  const src = api.historyBlobUrl(agentId, frame.id, 640);
  return gone.has(src) ? seen : { src, at: captured };
}
