import { apiUrl, csrfHeaders, get, requestJson } from "@/api/client";

export type MjpegStreamTuning = {
  jpegQ: number;
  intervalMs: number;
};

/** Multipart MJPEG URL; `session` must match {@link notifyMjpegViewerLeft}. `monitor` is a 0-based index (omit for primary). */
export function mjpegStreamUrl(
  agentId: string,
  session: string,
  tuning?: MjpegStreamTuning,
  monitor?: number,
): string {
  const qs = new URLSearchParams();
  qs.set("session", session);
  if (tuning) {
    qs.set("jpeg_q", String(tuning.jpegQ));
    qs.set("interval_ms", String(tuning.intervalMs));
  }
  if (monitor != null) {
    qs.set("monitor", String(monitor));
  }
  return apiUrl(`/agents/${agentId}/mjpeg?${qs.toString()}`);
}

/** Tell the server this dashboard tab stopped viewing live screen (sends `stop_capture` when last viewer). */
export function notifyMjpegViewerLeft(agentId: string, session: string): void {
  if (!session) return;
  void fetch(apiUrl(`/agents/${agentId}/mjpeg/leave`), {
    method: "POST",
    headers: { "Content-Type": "application/json", ...csrfHeaders() },
    body: JSON.stringify({ session }),
    credentials: "include",
    keepalive: true,
  }).catch(() => {
    /* best-effort */
  });
}

export type ClipboardRequest =
  | { action: "read"; control_token: string }
  | { action: "write"; control_token: string; text: string }
  | { action: "write"; control_token: string; png: string }
  /** Answers when the clipboard is no longer at revision `after`, or after a while anyway. */
  | { action: "watch"; control_token: string; after?: number };
export interface ClipboardReply {
  ok: true;
  text?: string;
  /** A picture, as base64 PNG. */
  png?: string;
  /** Changes with the clipboard; missing from older devices. */
  revision?: number;
}

export const remoteEndpoints = {
  /** When the newest picture of a running live screen was taken; null without one. Never starts it. */
  agentScreenAge: (agentId: string): Promise<{ captured_at: string | null }> =>
    get(`/agents/${encodeURIComponent(agentId)}/screen/age`),

  agentClipboard: (
    agentId: string,
    body: ClipboardRequest,
    signal?: AbortSignal,
  ): Promise<ClipboardReply> =>
    requestJson(`/agents/${encodeURIComponent(agentId)}/clipboard`, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...csrfHeaders() },
      body: JSON.stringify(body),
      signal,
    }),
};

/** Updates delivery without replacing the live session (and its input lease). */
export function tuneScreenStream(
  agentId: string,
  session: string,
  tuning: MjpegStreamTuning,
  signal?: AbortSignal,
) {
  return requestJson(`/agents/${encodeURIComponent(agentId)}/mjpeg/tuning`, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...csrfHeaders() },
    body: JSON.stringify({ session, jpeg_q: tuning.jpegQ, interval_ms: tuning.intervalMs }),
    signal,
  });
}
