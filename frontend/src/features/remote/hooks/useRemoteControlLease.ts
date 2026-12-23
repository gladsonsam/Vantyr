import { useCallback, useEffect, useRef, useState } from "react";
import type { WsEvent, WsStatus } from "@/api/types";
import { useWsBus } from "@/app/providers/useWsEvent";

export interface CaptureStamp {
  capture_id: string;
  geometry_revision: number;
}
interface CaptureScope {
  agentId: string;
  captureSession: string;
  captureIdentity: string | null;
}
interface Grant extends CaptureScope {
  token: string;
  deadline: number;
}
interface Pending extends CaptureScope {
  id: string;
  kind: "acquire" | "heartbeat";
  sentAt: number;
}
function sameScope(
  a: CaptureScope | null,
  b: Omit<CaptureScope, "captureSession"> & { captureSession: string | null },
) {
  return (
    a?.agentId === b.agentId &&
    a.captureSession === b.captureSession &&
    a.captureIdentity === b.captureIdentity
  );
}
/** Refusals that pass by themselves right after the picture changed (sign-in, admin prompt). */
const passing = (code: unknown) => /^(capture_|agent_offline)/.test(String(code));
/** Refusals of input that was on its way while the connection or the picture changed. */
const outdated = (code: unknown) =>
  /^(control_lease_|agent_offline$|module_report_required$)/.test(String(code));
const RESUME_TRIES = 20;

/**
 * The exclusive right to control a device. Once taken, control is kept until `release`: when the
 * connection drops, the tab was hidden or the screen switches to a sign-in or admin prompt, it is
 * asked for again as soon as there is a picture.
 */
export function useRemoteControlLease(
  agentId: string,
  enabled: boolean,
  send: (message: unknown) => void,
  options: { captureSession: string | null; getCaptureStamp?: () => CaptureStamp | null },
) {
  const captureSession = options.captureSession;
  const wsBus = useWsBus();
  const stampGetter = useRef(options.getCaptureStamp);
  const renderedStamp = options.getCaptureStamp?.();
  const captureIdentity = renderedStamp
    ? `${renderedStamp.capture_id}:${renderedStamp.geometry_revision}`
    : null;
  const identity = useRef(captureIdentity);
  const capture = useRef(captureSession);
  const [grant, setGrant] = useState<Grant | null>(null);
  /** Control was taken and not given back, though it may be on its way back right now. */
  const [kept, setKept] = useState(false);
  const [acquiringScope, setAcquiringScope] = useState<CaptureScope | null>(null);
  const [feedback, setFeedback] = useState<{
    agentId: string;
    captureSession: string | null;
    captureIdentity: string | null;
    error: string;
  } | null>(null);
  const current = useRef<Grant | null>(null);
  const pending = useRef<Pending | null>(null);
  const rejectedCapture = useRef<string | null>(null);
  const [rejectedSession, setRejectedSession] = useState<string | null>(null);
  const cancelled = useRef(new Map<string, string>());
  /** Tries left to get control back after losing it; 0 while nobody asked for control. */
  const resumes = useRef(0);
  const cancelPending = () => {
    if (pending.current) cancelled.current.set(pending.current.id, pending.current.agentId);
    pending.current = null;
    while (cancelled.current.size > 64)
      cancelled.current.delete(cancelled.current.keys().next().value!);
  };
  const sendRef = useRef(send);
  const allowed = useRef(enabled);
  const scope = useRef(agentId);
  // The click and socket handlers below read these between renders; mirror the
  // latest props here so they never close over a stale render snapshot.
  useEffect(() => {
    stampGetter.current = options.getCaptureStamp;
    identity.current = captureIdentity;
    capture.current = captureSession;
    sendRef.current = send;
    allowed.current = enabled;
    scope.current = agentId;
  });
  const setError = useCallback(
    (error: string, id = scope.current, session = capture.current, frame = identity.current) =>
      setFeedback((previous) =>
        previous?.agentId === id &&
        previous.captureSession === session &&
        previous.captureIdentity === frame &&
        previous.error === error
          ? previous
          : { agentId: id, captureSession: session, captureIdentity: frame, error },
      ),
    [],
  );
  /** Let go for now; control comes back with the next picture. */
  const pause = useCallback(() => {
    const previous = current.current;
    current.current = null;
    cancelPending();
    setGrant(null);
    setAcquiringScope(null);
    if (previous)
      sendRef.current({
        type: "control_release",
        agent_id: previous.agentId,
        lease_token: previous.token,
        request_id: crypto.randomUUID(),
      });
  }, []);
  const release = useCallback(() => {
    resumes.current = 0;
    setKept(false);
    pause();
  }, [pause]);
  /** The server no longer takes input from us. `true` when control comes back by itself. */
  const refused = useCallback(
    (code: unknown) => {
      if (resumes.current <= 1 || !outdated(code)) {
        release();
        return false;
      }
      resumes.current -= 1;
      pause();
      return true;
    },
    [pause, release],
  );
  const ask = useCallback(() => {
    if (!allowed.current || pending.current || current.current) return;
    const session = capture.current;
    if (session && rejectedCapture.current === session) return;
    if (
      !session ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(session)
    ) {
      setError("Reconnect live view before taking control.");
      return;
    }
    // Read the renderer's committed frame at the click, not a render snapshot or
    // the latest queued/decoded network geometry.
    const stamp = stampGetter.current?.() ?? null;
    if (stampGetter.current && !stamp) {
      setError("Wait for a verified displayed frame before taking control.");
      return;
    }
    const frame = stamp ? `${stamp.capture_id}:${stamp.geometry_revision}` : null;
    const id = crypto.randomUUID();
    pending.current = {
      agentId: scope.current,
      captureSession: session,
      captureIdentity: frame,
      id,
      kind: "acquire",
      sentAt: performance.now(),
    };
    setAcquiringScope({ agentId: scope.current, captureSession: session, captureIdentity: frame });
    setError("");
    sendRef.current({
      type: "control_acquire",
      agent_id: scope.current,
      capture_session: session,
      ...stamp,
      request_id: id,
    });
  }, [setError]);
  const acquire = useCallback(() => {
    resumes.current = 0;
    setKept(false);
    ask();
  }, [ask]);
  const resume = useCallback(() => {
    const ready = !document.hidden && stampGetter.current?.() !== null;
    if (resumes.current > 0 && ready) ask();
  }, [ask]);
  useEffect(() => {
    const fail = (message: string) => setError(message, agentId, captureSession, captureIdentity);
    /** Control that was held comes back by itself; only a failed first attempt needs telling. */
    const lose = (message: string) => {
      pause();
      if (resumes.current === 0) fail(message);
    };
    const ownsScope = (value: CaptureScope) =>
      sameScope(value, { agentId, captureSession, captureIdentity });
    // A click may read a newly committed display before React renders its
    // identity. Retain that matching request, but cancel any superseded scope.
    if (pending.current && !ownsScope(pending.current)) cancelPending();
    if (current.current && !ownsScope(current.current)) {
      const previous = current.current;
      current.current = null;
      sendRef.current({
        type: "control_release",
        agent_id: previous.agentId,
        lease_token: previous.token,
        request_id: crypto.randomUUID(),
      });
    }
    const onEvent = (message: WsEvent) => {
      if (message.event !== "control_lease") return;
      const cancelledAgent = cancelled.current.get(String(message.request_id));
      if (cancelledAgent && cancelledAgent === message.agent_id) {
        cancelled.current.delete(String(message.request_id));
        if (message.status === "granted" && typeof message.lease_token === "string")
          sendRef.current({
            type: "control_release",
            agent_id: cancelledAgent,
            lease_token: message.lease_token,
            request_id: crypto.randomUUID(),
          });
        return;
      }
      if (message.agent_id !== agentId) return;
      const request = pending.current;
      if (
        message.status === "revoked" &&
        current.current &&
        message.lease_token === current.current.token
      ) {
        pause();
        return;
      }
      if (!request || message.request_id !== request.id) return;
      pending.current = null;
      setAcquiringScope(null);
      const latest = stampGetter.current?.();
      const latestIdentity = latest ? `${latest.capture_id}:${latest.geometry_revision}` : null;
      const duration = message.expires_in_ms;
      if (
        message.status === "granted" &&
        allowed.current &&
        scope.current === agentId &&
        request.captureSession === capture.current &&
        request.captureIdentity === latestIdentity &&
        typeof message.lease_token === "string" &&
        typeof duration === "number" &&
        Number.isFinite(duration) &&
        duration > 0 &&
        duration <= 30000
      ) {
        if (request.kind === "heartbeat" && message.lease_token !== current.current?.token) {
          lose("Control session changed. Take control again.");
          return;
        }
        // Count transit time against the local deadline; never extend from receipt alone.
        const next = {
          agentId,
          captureSession: request.captureSession,
          captureIdentity: request.captureIdentity,
          token: message.lease_token,
          deadline: request.sentAt + duration,
        };
        // A late heartbeat's token is the current lease, which release() already returns.
        if (next.deadline <= performance.now()) {
          if (current.current?.token !== next.token)
            sendRef.current({
              type: "control_release",
              agent_id: agentId,
              lease_token: next.token,
              request_id: crypto.randomUUID(),
            });
          lose("Control confirmation arrived too late. Try again.");
          return;
        }
        current.current = next;
        resumes.current = RESUME_TRIES;
        setGrant(next);
        setKept(true);
        fail("");
      } else {
        if (
          message.status === "granted" &&
          typeof message.lease_token === "string" &&
          message.lease_token !== current.current?.token
        )
          sendRef.current({
            type: "control_release",
            agent_id: agentId,
            lease_token: message.lease_token,
            request_id: crypto.randomUUID(),
          });
        if (resumes.current > 1 && (request.kind === "heartbeat" || passing(message.code))) {
          resumes.current -= 1;
          pause();
          return;
        }
        release();
        const mustReconnect =
          message.code === "capture_geometry_stale" ||
          message.code === "capture_session_stale" ||
          message.code === "capture_selection_stale";
        if (mustReconnect) {
          rejectedCapture.current = request.captureSession;
          setRejectedSession(request.captureSession);
        }
        setError(
          typeof message.error === "string"
            ? message.error
            : "Control was not granted. Check device permissions and try again.",
          agentId,
          captureSession,
          mustReconnect ? null : captureIdentity,
        );
      }
    };
    const onVisibility = () => {
      if (document.hidden) pause();
    };
    const onStatus = (status: WsStatus) => {
      if (status !== "connected") pause();
    };
    const unsubscribeEvents = wsBus.subscribe(onEvent);
    const unsubscribeStatus = wsBus.subscribeStatus(onStatus);
    document.addEventListener("visibilitychange", onVisibility);
    const timer = window.setInterval(() => {
      const now = performance.now(),
        active = current.current,
        request = pending.current;
      if (active && now >= active.deadline) {
        lose("Control expired. Take control again.");
        return;
      }
      if (request && now - request.sentAt >= 5000) {
        lose("Control confirmation timed out. Try again.");
        return;
      }
      if (active && !request && !document.hidden && active.deadline - now <= 10000) {
        const id = crypto.randomUUID();
        pending.current = {
          agentId: active.agentId,
          captureSession: active.captureSession,
          captureIdentity: active.captureIdentity,
          id,
          kind: "heartbeat",
          sentAt: now,
        };
        sendRef.current({
          type: "control_heartbeat",
          agent_id: active.agentId,
          capture_session: active.captureSession,
          lease_token: active.token,
          request_id: id,
        });
      }
      resume();
    }, 500);
    resume();
    return () => {
      window.clearInterval(timer);
      unsubscribeEvents();
      unsubscribeStatus();
      document.removeEventListener("visibilitychange", onVisibility);
      const previous = current.current;
      if (pending.current && ownsScope(pending.current)) cancelPending();
      if (previous && ownsScope(previous)) {
        current.current = null;
        sendRef.current({
          type: "control_release",
          agent_id: previous.agentId,
          lease_token: previous.token,
          request_id: crypto.randomUUID(),
        });
      }
    };
  }, [agentId, captureSession, captureIdentity, pause, release, resume, setError, wsBus]);
  // Another device, or gone: nothing to come back to.
  useEffect(() => release, [agentId, release]);
  // No lease is valid while disabled: drop the lease state during render. The
  // effect below only notifies the server, which React must not touch during render.
  if (!enabled && (grant !== null || acquiringScope !== null)) {
    setGrant(null);
    setAcquiringScope(null);
  }
  // Cancel an in-flight acquire too: left pending, it blocks every later click
  // until the 5 s confirmation timeout.
  useEffect(() => {
    if (enabled) return;
    cancelPending();
    const previous = current.current;
    if (previous) {
      current.current = null;
      sendRef.current({
        type: "control_release",
        agent_id: previous.agentId,
        lease_token: previous.token,
        request_id: crypto.randomUUID(),
      });
    }
  }, [enabled]);
  const rendered = { agentId, captureSession, captureIdentity };
  const token =
    enabled &&
    grant &&
    sameScope(grant, rendered) &&
    // oxlint-disable-next-line react/purity -- lease-expiry freshness guard evaluated at render; the 500 ms interval effect is the authoritative expiry path and a ticking clock state would only add renders.
    grant.deadline > performance.now()
      ? grant.token
      : null;
  return {
    token,
    kept,
    reconnectRequired: rejectedSession !== null && rejectedSession === captureSession,
    acquiring: sameScope(acquiringScope, rendered),
    error:
      feedback?.agentId === agentId &&
      feedback.captureSession === captureSession &&
      (feedback.captureIdentity === null || feedback.captureIdentity === captureIdentity)
        ? feedback.error
        : "",
    acquire,
    release,
    pause,
    refused,
  };
}
