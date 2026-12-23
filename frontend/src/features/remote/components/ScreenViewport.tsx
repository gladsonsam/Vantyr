import type { CSSProperties, ReactNode, RefObject } from "react";
import { Monitor } from "lucide-react";
import { DeviceStill } from "@/features/devices/components/DeviceStill";
import type { DevicePicture } from "@/features/devices/lib/devicePicture";
import type { RemoteInput } from "@/features/remote/hooks/useRemoteInput";
import type { FrameSource } from "@/features/remote/lib/screenStreamSource";

export interface ViewportInput {
  /** Show the input overlay (control held, or panning the local view). */
  show: boolean;
  overlayRef: RefObject<HTMLDivElement | null>;
  handlers: RemoteInput["overlayHandlers"];
  label: string;
  /** Draw the trackpad cursor marker. */
  showCursor: boolean;
  cursorRef: RefObject<HTMLSpanElement | null>;
}

/** Focusable layer over the frame that receives pointer, wheel and keyboard input. */
function InputOverlay({
  input: { show, overlayRef, handlers, label, showCursor, cursorRef },
}: {
  input: ViewportInput;
}) {
  if (!show) return null;
  return (
    <div
      ref={overlayRef}
      className="vantyr-remote-overlay"
      {...handlers}
      tabIndex={0}
      role="application"
      aria-label={label}
    >
      {showCursor && <span ref={cursorRef} className="remote-trackpad-cursor" aria-hidden="true" />}
    </div>
  );
}

/**
 * The live screen container: the frame (from the stream source), its status overlays and the
 * input overlay, plus `children` (toolbar, dialogs) inside the same fullscreen tree.
 */
export function ScreenViewport({
  containerRef,
  onFocusLeave,
  frames,
  streamEnabled,
  frameVisible,
  online,
  aspectRatio,
  fullscreen,
  pseudoFs,
  transform,
  placeholder,
  still,
  failed,
  input,
  note,
  children,
}: {
  containerRef: RefObject<HTMLDivElement | null>;
  /** Focus moved out of the viewer. */
  onFocusLeave: () => void;
  frames: FrameSource;
  streamEnabled: boolean;
  frameVisible: boolean;
  online: boolean;
  aspectRatio: string | null;
  fullscreen: boolean;
  pseudoFs: boolean;
  transform: string;
  /** Shown before the first frame: headline and optional detail lines. */
  placeholder: { title: string; detail?: string };
  /** Stands in for the picture until the first live frame. */
  still?: { picture: DevicePicture; name: string };
  /** No live picture is coming; without a still the stage shrinks to its message. */
  failed: boolean;
  input: ViewportInput;
  /** Shown over the picture, for example how far a file is; empty for none. */
  note: string;
  children: ReactNode;
}) {
  const onBlur = (event: React.FocusEvent<HTMLDivElement>) => {
    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) onFocusLeave();
  };

  const live = frameVisible || frames.selfLive;

  const isMaximized = fullscreen || pseudoFs;
  return (
    <div
      ref={containerRef}
      onBlur={onBlur}
      className={`screen-remote-panel flex min-w-0 flex-1 flex-col overflow-hidden rounded-xl border border-border/70 bg-card${isMaximized ? " screen-remote-maximized" : ""}${isMaximized ? " border-0! bg-black!" : ""}`}
      style={panelStyle(isMaximized, pseudoFs)}
    >
      <div
        className="screen-remote-stage"
        data-shared="screen"
        data-live={live || undefined}
        style={stageStyle(
          isMaximized,
          frames.selfLive || Boolean(still) || (streamEnabled && !failed),
          aspectRatio,
        )}
      >
        {frames.render({ streamEnabled, visible: frameVisible, transform })}

        <BeforeLive
          still={still}
          live={live}
          connecting={streamEnabled && !failed}
          placeholder={placeholder}
        />

        {/* A quiet live label while windowed; maximized, the desktop gets every pixel. The placeholder above already explains connecting and offline. */}
        {online && !isMaximized && live && (
          <span title="Live desktop" className="remote-live-badge">
            Live
          </span>
        )}

        <InputOverlay input={input} />
        {note && (
          <p role="status" className="remote-screen-note">
            {note}
          </p>
        )}
      </div>

      {children}
    </div>
  );
}

/**
 * What the stage shows without a live frame: the last still. The words come when there is none, or
 * over it when there is a problem; while it connects the picture says enough.
 */
function BeforeLive({
  still,
  live,
  connecting,
  placeholder,
}: {
  still: { picture: DevicePicture; name: string } | undefined;
  live: boolean;
  connecting: boolean;
  placeholder: { title: string; detail?: string };
}) {
  return (
    <>
      {still ? (
        <DeviceStill
          {...still}
          hidden={live}
          dimmed={!connecting}
          className="bg-[#0a0b0d] object-contain"
        />
      ) : null}
      <ScreenPlaceholder visible={!live && !(still && connecting)} placeholder={placeholder} />
    </>
  );
}

function ScreenPlaceholder({
  visible,
  placeholder,
}: {
  visible: boolean;
  placeholder: { title: string; detail?: string };
}) {
  if (!visible) return null;
  return (
    <div className="remote-screen-placeholder" role="status">
      <Monitor size={28} aria-hidden="true" />
      <strong>{placeholder.title}</strong>
      {placeholder.detail && <span>{placeholder.detail}</span>}
    </div>
  );
}
function panelStyle(maximized: boolean, pseudoFs: boolean): CSSProperties {
  return {
    flex: "1 1 0",
    ...(maximized ? { borderRadius: 0 } : {}),
    ...(pseudoFs
      ? ({ position: "fixed", inset: 0, zIndex: 3000, width: "100vw", height: "100vh" } as const)
      : {}),
  };
}
function stageStyle(
  maximized: boolean,
  active: boolean,
  aspectRatio: string | null,
): CSSProperties {
  return {
    position: "relative",
    width: "100%",
    ...(maximized
      ? { flex: 1, minHeight: 0 }
      : active
        ? {
            aspectRatio: aspectRatio ?? "16 / 9",
            // Leaves the first cards in sight; Fullscreen is one press away.
            maxHeight: "max(160px, min(66svh, 860px))",
          }
        : { height: 160 }),
    background: "#0a0b0d",
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    overflow: "hidden",
  };
}
