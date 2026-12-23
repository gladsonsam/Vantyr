import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import type { DisplayedRemoteFrame } from "@/features/remote/hooks/useMjpegFrames";
import type { RemoteKeyboardHandle } from "@/features/remote/components/RemoteSoftwareKeyboard";
import { pastedContent, type ClipboardSync } from "@/features/remote/lib/clipboardSync";
import { controlGeometryAvailable } from "@/features/remote/lib/remoteFrame";
import { RemoteHeldInput } from "@/features/remote/lib/remoteHeldInput";
import {
  buttonName,
  createWheelAccumulator,
  isModifierKey,
  keyDownAction,
} from "@/features/remote/lib/remoteKeys";
import { isApplePlatform, RemoteKeyboard } from "@/features/remote/lib/remoteKeyboard";
import { remoteImagePoint } from "@/features/remote/lib/remotePointer";
import {
  clampPan,
  cursorLocation,
  remoteTextChunks,
  touchPoint,
  type Point,
  type TouchAction,
  type TouchMode,
} from "@/features/remote/lib/remoteTouch";
import type {
  CaptureStamp,
  FrameSource,
  FrameSurface,
} from "@/features/remote/lib/screenStreamSource";

/**
 * Map a pointer position (clientX/Y) to remote-host pixel coordinates.
 *
 * The stream image uses `objectFit: contain`, so the rendered pixels may be
 * letterboxed / pillarboxed inside the element's CSS box (especially in
 * fullscreen where the viewport ratio can differ from the stream ratio).
 * We compute the actual rendered image area first, then map into it.
 */
function pointerToImageCoords(
  img: FrameSurface,
  clientX: number,
  clientY: number,
  clampDrag = false,
): Point | null {
  return remoteImagePoint(
    img.getBoundingClientRect(),
    img.naturalWidth,
    img.naturalHeight,
    clientX,
    clientY,
    clampDrag,
  );
}

/** Some browsers send no paste event while their clipboard is empty. */
const PASTE_EVENT_MS = 150;

type Gesture = {
  id: number;
  start: Point;
  last: Point;
  point: Point;
  moved: boolean;
  scroll: Point;
  action: TouchAction;
};

/**
 * Remote control input over the live screen: mouse, touch (direct or trackpad, tap / right /
 * drag / scroll / local pan), wheel and keyboard mapped to agent commands, sent with the control
 * lease and the displayed frame's capture stamp. Tracks held keys/buttons so they are released
 * when control ends, focus leaves, the display changes or the frame geometry is replaced. Also
 * owns the local view (zoom, pan) and the trackpad cursor marker.
 */
export function useRemoteInput({
  agentId,
  sendWsMessage,
  leaseToken,
  inputEnabled,
  controlling,
  frames,
  monitorIndex,
  overlayRef,
  containerRef,
  keyboardRef,
  beforeDisplayRef,
  layout,
  onScreenGesture,
  physicalKeys,
  clipboard,
  onFiles,
}: {
  agentId: string;
  sendWsMessage: (msg: unknown) => void;
  leaseToken: string | null;
  /** Control is held and allowed right now. */
  inputEnabled: boolean;
  /** As `inputEnabled`, or control is about to be back; what is typed then goes nowhere. */
  controlling: boolean;
  frames: Pick<FrameSource, "surface" | "inputStamp" | "verifiedNow">;
  monitorIndex: number | null;
  overlayRef: RefObject<HTMLDivElement | null>;
  containerRef: RefObject<HTMLDivElement | null>;
  keyboardRef: RefObject<RemoteKeyboardHandle | null>;
  /** Receives the frame-replacement handler (called by the stream before each new frame). */
  beforeDisplayRef: RefObject<(frame: DisplayedRemoteFrame | null) => void>;
  /** Layout inputs that move the frame on screen (re-place the trackpad cursor marker). */
  layout: { fullscreen: boolean; pseudoFs: boolean; aspectRatio: string | null };
  /** A click on the screen: the user gesture a failed keyboard lock needs to be retried. */
  onScreenGesture?: () => void;
  /** The device presses keys by their place on the keyboard; older ones take named keys and text. */
  physicalKeys: boolean;
  /** Pasting goes through the device's clipboard; null when it can only be typed. */
  clipboard: ClipboardSync | null;
  /** Files dropped or pasted on the screen; null when the device cannot take them. */
  onFiles: ((files: File[]) => void) | null;
}) {
  const { surface, inputStamp, verifiedNow } = frames;
  const lastPresentedIdentity = useRef<string | null>(null);
  const inputContext = useRef<{
    agentId: string;
    token: string | null;
    stamp: CaptureStamp | null;
  } | null>(null);
  /** rAF token for batching mouse-move messages. */
  const rafMoveRef = useRef<number | null>(null);
  const pendingMoveRef = useRef<Point | null>(null);
  const [heldInputValue] = useState(() => new RemoteHeldInput());
  const heldInput = useRef(heldInputValue);
  const [keyboard] = useState(() => new RemoteKeyboard(isApplePlatform()));
  const pasteTimer = useRef<number>(undefined);
  /** Keys typed while a paste is on its way to the device; they come after it. */
  const waitingKeys = useRef<Record<string, unknown>[] | null>(null);
  const inputEnabledRef = useRef(false);
  const [touchMode, setTouchMode] = useState<TouchMode>("direct");
  const [touchAction, setTouchAction] = useState<TouchAction>("tap");
  const [inputError, setInputError] = useState("");
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState<Point>({ x: 0, y: 0 });
  const cursor = useRef<Point | null>(null);
  const [cursorPreview, setCursorPreview] = useState<Point | null>(null);
  const cursorMarker = useRef<HTMLSpanElement>(null);
  const gesture = useRef<Gesture | null>(null);

  const pointerAllowedNow = () => inputEnabledRef.current && verifiedNow();
  // The overlay handlers below read this between renders; mirror the prop here
  // so they never close over a stale render snapshot.
  useEffect(() => {
    inputEnabledRef.current = inputEnabled;
  });

  useEffect(() => {
    return () => {
      // Cancel any pending rAF move flush on unmount.
      if (rafMoveRef.current) cancelAnimationFrame(rafMoveRef.current);
      window.clearTimeout(pasteTimer.current);
    };
  }, []);

  // Auto-focus overlay so keyboard events are captured immediately when
  // remote control is toggled on, and again after fullscreen starts or ends:
  // the Fullscreen button that was just clicked would otherwise keep focus and
  // swallow the first keys (Enter/Space would re-toggle fullscreen).
  const inFullscreen = layout.fullscreen || layout.pseudoFs;
  useEffect(() => {
    if (controlling) {
      overlayRef.current?.focus();
    }
  }, [controlling, inFullscreen, overlayRef]);

  const ctrl = useCallback(
    (cmd: Record<string, unknown>, release = false) => {
      if (release && (cmd.type === "KeyUp" || cmd.type === "MouseUp")) {
        const context = inputContext.current;
        if (context)
          sendWsMessage({
            type: "control",
            agent_id: context.agentId,
            lease_token: context.token,
            cmd: { ...cmd, ...context.stamp },
          });
        return;
      }
      if (!inputEnabledRef.current) return;
      const { ok, stamp } = inputStamp();
      if (!ok) return;
      inputContext.current = { agentId, token: leaseToken, stamp };
      sendWsMessage({
        type: "control",
        agent_id: agentId,
        lease_token: leaseToken,
        cmd: { ...cmd, ...stamp },
      });
    },
    [agentId, sendWsMessage, leaseToken, inputStamp],
  );

  const releaseHeldInput = useCallback(() => {
    gesture.current = null;
    keyboardRef.current?.cancel();
    if (rafMoveRef.current != null) cancelAnimationFrame(rafMoveRef.current);
    rafMoveRef.current = null;
    pendingMoveRef.current = null;
    waitingKeys.current = null;
    keyboard.releaseAll().forEach((cmd) => ctrl(cmd, true));
    heldInput.current.releaseAll().forEach((cmd) => ctrl(cmd, true));
    inputContext.current = null;
  }, [ctrl, keyboard, keyboardRef]);
  useLayoutEffect(() => {
    beforeDisplayRef.current = (frame) => {
      const g = frame?.geometry;
      const identity = g ? `${g.capture_id}:${g.geometry_revision}` : null;
      if (lastPresentedIdentity.current !== identity || !frame || !controlGeometryAvailable(g)) {
        releaseHeldInput();
        cursor.current = null;
        setCursorPreview(null);
      }
      if (!controlGeometryAvailable(g)) inputEnabledRef.current = false;
      lastPresentedIdentity.current = identity;
    };
  }, [releaseHeldInput, beforeDisplayRef]);
  const releasePointer = useCallback(() => {
    gesture.current = null;
    if (rafMoveRef.current !== null) cancelAnimationFrame(rafMoveRef.current);
    rafMoveRef.current = null;
    pendingMoveRef.current = null;
    heldInput.current.releaseButtons().forEach((cmd) => ctrl(cmd, true));
  }, [ctrl]);
  useEffect(() => {
    if (!inputEnabled) {
      releaseHeldInput();
      return;
    }
    const onVisibility = () => {
      if (document.hidden) releaseHeldInput();
    };
    window.addEventListener("blur", releaseHeldInput);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("blur", releaseHeldInput);
      document.removeEventListener("visibilitychange", onVisibility);
      releaseHeldInput();
    };
  }, [inputEnabled, monitorIndex, releaseHeldInput]);

  /** Stop accepting input until control is granted again (rejected / session ended). */
  const disable = useCallback(() => {
    inputEnabledRef.current = false;
    releaseHeldInput();
  }, [releaseHeldInput]);

  const sendText = useCallback(
    (text: string) => {
      if (!inputEnabledRef.current) return false;
      try {
        remoteTextChunks(text).forEach((chunk) => ctrl({ type: "TypeText", text: chunk }));
        setInputError("");
        return true;
      } catch (error) {
        setInputError((error as Error).message);
        return false;
      }
    },
    [ctrl],
  );
  // A new device or monitor resets the local view during render; the cursor
  // marker ref resets in the effect below, which owns the DOM-adjacent refs.
  const [prevViewScope, setPrevViewScope] = useState({ agentId, monitorIndex });
  if (prevViewScope.agentId !== agentId || prevViewScope.monitorIndex !== monitorIndex) {
    setPrevViewScope({ agentId, monitorIndex });
    setCursorPreview(null);
    setZoom(1);
    setPan({ x: 0, y: 0 });
    setInputError("");
  }
  useEffect(() => {
    cursor.current = null;
  }, [agentId, monitorIndex]);

  // Rotation, browser chrome and software-keyboard changes can shrink the stage.
  // Cancel a gesture before reclamping the local view to the new dimensions.
  useEffect(() => {
    const stage = containerRef.current?.querySelector<HTMLElement>(".screen-remote-stage");
    if (!stage) return;
    const resize = () => {
      releasePointer();
      const bounds = stage.getBoundingClientRect(),
        img = surface();
      setPan((previous) =>
        clampPan(
          previous,
          bounds.width,
          bounds.height,
          zoom,
          img?.naturalWidth,
          img?.naturalHeight,
        ),
      );
    };
    const observer = typeof ResizeObserver === "function" ? new ResizeObserver(resize) : null;
    observer?.observe(stage);
    window.addEventListener("resize", resize);
    window.visualViewport?.addEventListener("resize", resize);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", resize);
      window.visualViewport?.removeEventListener("resize", resize);
    };
  }, [zoom, surface, releasePointer, containerRef]);

  const { fullscreen, pseudoFs, aspectRatio } = layout;
  useLayoutEffect(() => {
    const img = surface(),
      marker = cursorMarker.current,
      overlay = overlayRef.current;
    if (!img || !marker || !overlay || !cursorPreview) return;
    const point = cursorLocation(
      img.getBoundingClientRect(),
      img.naturalWidth,
      img.naturalHeight,
      cursorPreview,
    );
    if (!point) {
      marker.style.display = "none";
      return;
    }
    const bounds = overlay.getBoundingClientRect();
    marker.style.display = "block";
    marker.style.left = `${point.x - bounds.left}px`;
    marker.style.top = `${point.y - bounds.top}px`;
  }, [cursorPreview, zoom, pan, touchMode, fullscreen, pseudoFs, aspectRatio, surface, overlayRef]);

  const beginTouch = (event: React.PointerEvent<HTMLDivElement>) => {
    if (
      gesture.current ||
      (!inputEnabledRef.current && touchAction !== "pan") ||
      (["tap", "right", "drag"].includes(touchAction) && !pointerAllowedNow())
    )
      return;
    const img = surface();
    if (!img && touchAction !== "pan") return;
    const client = { x: event.clientX, y: event.clientY };
    const current = cursor.current ?? {
      x: (img?.naturalWidth ?? 0) / 2,
      y: (img?.naturalHeight ?? 0) / 2,
    };
    const point =
      touchAction === "pan"
        ? current
        : touchPoint(
            touchMode,
            img!.getBoundingClientRect(),
            img!.naturalWidth,
            img!.naturalHeight,
            client,
            current,
            { x: 0, y: 0 },
          );
    if (!point) return;
    event.preventDefault();
    event.currentTarget.focus();
    event.currentTarget.setPointerCapture(event.pointerId);
    gesture.current = {
      id: event.pointerId,
      start: client,
      last: client,
      point,
      moved: false,
      scroll: { x: 0, y: 0 },
      action: touchAction,
    };
    cursor.current = point;
    setCursorPreview(point);
    if (touchAction === "drag") {
      heldInput.current.buttonDown("left", point);
      ctrl({ type: "MouseDown", ...point, button: "left" });
    }
  };
  const moveTouch = (event: React.PointerEvent<HTMLDivElement>) => {
    const state = gesture.current;
    if (!state || state.id !== event.pointerId) return;
    event.preventDefault();
    const client = { x: event.clientX, y: event.clientY },
      delta = { x: client.x - state.last.x, y: client.y - state.last.y };
    state.last = client;
    if (Math.hypot(client.x - state.start.x, client.y - state.start.y) > 8) state.moved = true;
    if (state.action === "pan") {
      const bounds = event.currentTarget.getBoundingClientRect();
      setPan((previous) =>
        clampPan(
          { x: previous.x + delta.x, y: previous.y + delta.y },
          bounds.width,
          bounds.height,
          zoom,
          surface()?.naturalWidth,
          surface()?.naturalHeight,
        ),
      );
      return;
    }
    if (!inputEnabledRef.current) return;
    if (state.action === "scroll") {
      state.scroll.x -= delta.x;
      state.scroll.y -= delta.y;
      const dx = Math.max(-10, Math.min(10, Math.trunc(state.scroll.x / 40))),
        dy = Math.max(-10, Math.min(10, Math.trunc(state.scroll.y / 40)));
      if (dx || dy) {
        ctrl({ type: "MouseScroll", delta_x: dx, delta_y: dy });
        state.scroll.x -= dx * 40;
        state.scroll.y -= dy * 40;
      }
      return;
    }
    const img = surface();
    if (!img) return;
    const point = touchPoint(
      touchMode,
      img.getBoundingClientRect(),
      img.naturalWidth,
      img.naturalHeight,
      client,
      state.point,
      delta,
      state.action === "drag",
    );
    if (!point) return;
    state.point = point;
    cursor.current = point;
    setCursorPreview(point);
    heldInput.current.move(point);
    if (touchMode === "trackpad" || state.action === "drag") ctrl({ type: "MouseMove", ...point });
  };
  const endTouch = (event: React.PointerEvent<HTMLDivElement>) => {
    const state = gesture.current;
    if (!state || state.id !== event.pointerId) return;
    if (event.clientX !== state.last.x || event.clientY !== state.last.y) moveTouch(event);
    if (Math.hypot(event.clientX - state.start.x, event.clientY - state.start.y) > 8)
      state.moved = true;
    gesture.current = null;
    event.preventDefault();
    if (state.action === "drag") {
      if (heldInput.current.buttonUp("left"))
        ctrl({ type: "MouseUp", ...state.point, button: "left" }, true);
    } else if (
      inputEnabledRef.current &&
      !state.moved &&
      (state.action === "tap" || state.action === "right")
    ) {
      const button = state.action === "right" ? "right" : "left";
      ctrl({ type: "MouseDown", ...state.point, button });
      ctrl({ type: "MouseUp", ...state.point, button });
    }
  };

  /** rAF-batched mouse move — fires at most once per animation frame. */
  const flushMouseMove = useCallback(() => {
    rafMoveRef.current = null;
    const pt = pendingMoveRef.current;
    if (!pt) return;
    pendingMoveRef.current = null;
    ctrl({ type: "MouseMove", x: pt.x, y: pt.y });
  }, [ctrl]);

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.pointerType === "touch" || touchAction === "pan") {
      moveTouch(e);
      return;
    }
    if (!pointerAllowedNow() || !e.isPrimary || !surface()) return;
    const pt = pointerToImageCoords(surface()!, e.clientX, e.clientY, e.buttons !== 0);
    if (!pt) return;
    heldInput.current.move(pt);
    pendingMoveRef.current = pt;
    if (!rafMoveRef.current) {
      rafMoveRef.current = requestAnimationFrame(flushMouseMove);
    }
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.pointerType === "touch" || touchAction === "pan") {
      beginTouch(e);
      return;
    }
    onScreenGesture?.();
    if (!pointerAllowedNow() || !surface()) return;
    const pt = pointerToImageCoords(surface()!, e.clientX, e.clientY);
    if (!pt) return;
    e.preventDefault();
    // `preventDefault` above stops the browser from focusing the overlay on
    // click, so do it explicitly — keyboard events only reach the overlay
    // while it holds focus, and clicking the screen is the natural way users
    // expect to "grab" keyboard input.
    (e.currentTarget as HTMLDivElement).focus();
    // Capture pointer so drag events keep firing even outside the element.
    (e.currentTarget as HTMLDivElement).setPointerCapture(e.pointerId);
    heldInput.current.buttonDown(buttonName(e.button), pt);
    ctrl({ type: "MouseDown", x: pt.x, y: pt.y, button: buttonName(e.button) });
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.pointerType === "touch" || touchAction === "pan") {
      endTouch(e);
      return;
    }
    if (!pointerAllowedNow() || !surface()) return;
    e.preventDefault();
    const pt = pointerToImageCoords(surface()!, e.clientX, e.clientY, true);
    if (!pt) return;
    if (heldInput.current.buttonUp(buttonName(e.button)))
      ctrl({ type: "MouseUp", x: pt.x, y: pt.y, button: buttonName(e.button) });
  };

  // Wheel must be a *native* non-passive listener: React's synthetic `onWheel`
  // is registered passively, so `preventDefault()` there is a no-op and the
  // dashboard page scrolls instead of the remote desktop. Attaching directly to
  // the overlay with { passive: false } lets us both forward the scroll to the
  // agent and stop the page from scrolling underneath it.
  useEffect(() => {
    const el = overlayRef.current;
    if (!el || !controlling || touchAction === "pan") return;
    const notches = createWheelAccumulator();
    const onWheelNative = (e: WheelEvent) => {
      e.preventDefault();
      const scroll = notches(e);
      if (scroll) ctrl({ type: "MouseScroll", delta_x: scroll.dx, delta_y: scroll.dy });
    };
    el.addEventListener("wheel", onWheelNative, { passive: false });
    return () => el.removeEventListener("wheel", onWheelNative);
  }, [controlling, touchAction, ctrl, overlayRef]);

  const sendKeys = useCallback(
    (commands: Record<string, unknown>[]) => {
      if (waitingKeys.current) waitingKeys.current.push(...commands);
      else commands.forEach((cmd) => ctrl(cmd));
    },
    [ctrl],
  );

  /** Bring this computer's clipboard to the device and paste it there, or type it. */
  const paste = useCallback(
    async (data: DataTransfer | null) => {
      const pasted = data ? pastedContent(data) : ({ kind: "content", content: null } as const);
      if (pasted.kind === "files") {
        if (onFiles) onFiles(pasted.files);
        else setInputError("This device can’t take pasted files.");
        return;
      }
      const { content } = pasted;
      const text = content && "text" in content ? content.text : "";
      if (!clipboard || !physicalKeys) {
        releaseHeldInput();
        if (text) sendText(text);
        else if (content) setInputError("This device can’t take pasted pictures.");
        return;
      }
      if (waitingKeys.current) return;
      const keys = keyboard.paste();
      const waiting: Record<string, unknown>[] = [];
      waitingKeys.current = waiting;
      let shared = true;
      try {
        await clipboard.send(content);
      } catch {
        shared = false;
      }
      // Control ended meanwhile, and with it everything that was waiting.
      if (waitingKeys.current !== waiting) return;
      waitingKeys.current = null;
      if (shared) keys.forEach((cmd) => ctrl(cmd));
      else if (text) {
        // The sign-in screen and admin prompts take typing only.
        releaseHeldInput();
        sendText(text);
      } else setInputError("Couldn’t paste the picture.");
      waiting.forEach((cmd) => ctrl(cmd));
    },
    [clipboard, ctrl, keyboard, onFiles, physicalKeys, releaseHeldInput, sendText],
  );

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (!inputEnabledRef.current) {
        // Meant for the device, so it must not scroll this page or press its buttons.
        if (controlling) e.preventDefault();
        return;
      }
      if (e.nativeEvent.isComposing) return;
      if (physicalKeys) {
        // The browser answers with a paste event that carries the clipboard.
        if (keyboard.isPaste(e.nativeEvent)) {
          window.clearTimeout(pasteTimer.current);
          pasteTimer.current = window.setTimeout(() => void paste(null), PASTE_EVENT_MS);
          return;
        }
        const commands = keyboard.keyDown(e.nativeEvent);
        if (commands) {
          e.preventDefault();
          sendKeys(commands);
          return;
        }
      }
      // Let the browser deliver a paste event containing the text explicitly
      // pasted by the user. Do not forward Ctrl/Meta+V to the remote clipboard.
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "v") {
        releaseHeldInput();
        return;
      }
      e.preventDefault();
      const action = keyDownAction(e);
      if (!action) return;
      if (action.kind === "modifier") {
        if (heldInput.current.keyDown(action.key)) ctrl({ type: "KeyDown", key: action.key });
      } else if (action.kind === "special") {
        ctrl({ type: "KeyPress", key: action.key });
      } else if (action.kind === "char") {
        ctrl({ type: "KeyChar", char: action.char });
      } else {
        sendText(action.text);
      }
    },
    [controlling, ctrl, keyboard, paste, physicalKeys, sendKeys, sendText, releaseHeldInput],
  );

  const handleKeyUp = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (!inputEnabledRef.current) return;
      e.preventDefault();
      if (physicalKeys) sendKeys(keyboard.keyUp(e.nativeEvent));
      if (isModifierKey(e.key)) {
        if (heldInput.current.keyUp(e.key.toLowerCase()))
          ctrl({ type: "KeyUp", key: e.key.toLowerCase() });
      }
    },
    [ctrl, keyboard, physicalKeys, sendKeys],
  );

  return {
    ctrl,
    sendText,
    releaseHeldInput,
    disable,
    /** Control is enabled right now (also false between renders once disabled). */
    enabledNow: () => inputEnabledRef.current,
    touchMode,
    setTouchMode,
    touchAction,
    setTouchAction,
    inputError,
    setInputError,
    zoom,
    setZoom,
    pan,
    setPan,
    cursorPreview,
    cursorMarkerRef: cursorMarker,
    /** Handlers for the input overlay above the frame. */
    overlayHandlers: {
      onPointerMove: handlePointerMove,
      onPointerDown: handlePointerDown,
      onPointerUp: handlePointerUp,
      onPointerCancel: releaseHeldInput,
      onLostPointerCapture: releasePointer,
      onBlur: releaseHeldInput,
      onPaste: (event: React.ClipboardEvent<HTMLDivElement>) => {
        if (!inputEnabledRef.current) return;
        event.preventDefault();
        window.clearTimeout(pasteTimer.current);
        void paste(event.clipboardData);
      },
      onDragOver: (event: React.DragEvent) => {
        if (onFiles && event.dataTransfer.types.includes("Files")) event.preventDefault();
      },
      onDrop: (event: React.DragEvent) => {
        if (!onFiles || event.dataTransfer.files.length === 0) return;
        event.preventDefault();
        onFiles([...event.dataTransfer.files]);
      },
      onKeyDown: handleKeyDown,
      onKeyUp: handleKeyUp,
      onContextMenu: (e: React.MouseEvent) => e.preventDefault(),
    },
  };
}

export type RemoteInput = ReturnType<typeof useRemoteInput>;
