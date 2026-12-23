import type { ReactNode, RefObject } from "react";
import { Button } from "@vantyr/ui/components/button";
import {
  ChevronDown,
  Clipboard,
  Keyboard,
  Maximize2,
  Minimize2,
  MoreHorizontal,
  MousePointer2,
  RefreshCw,
  Volume2,
  VolumeX,
} from "lucide-react";
import type { useImmersiveChrome } from "@/features/remote/hooks/useImmersiveChrome";
import { RemoteStatus } from "./RemoteStatus";
import { RemoteSoftwareKeyboard, type RemoteKeyboardHandle } from "./RemoteSoftwareKeyboard";

/**
 * One row under the live screen: take or release control, a note when something is in the way, and
 * the tools as icons. Keyboard and clipboard join them once you are in control.
 */
type ToolbarProps = {
  /** What is on the screen; stands where the note goes while there is none. */
  inFront: ReactNode;
  control: {
    /** Whether this person and this device allow control at all; without it there is no button. */
    possible: boolean;
    active: boolean;
    acquiring: boolean;
    allowed: boolean;
    /** Another viewer holds the control lease. */
    busy: boolean;
    onToggle: () => void;
    /** Maximize and take control in one click. */
    onFullscreen: () => void;
    fullscreenActive: boolean;
    /** The plain fullscreen button takes control too, so it needs no second button. */
    fullscreenTakesControl: boolean;
  };
  /** Keyboard note beside the session mode (empty when there is nothing to say). */
  hint: string;
  keyboard: {
    open: boolean;
    enabled: boolean;
    ref: RefObject<RemoteKeyboardHandle | null>;
    onToggle: () => void;
    onText: (text: string) => boolean;
  };
  tools: {
    open: boolean;
    triggerRef: RefObject<HTMLButtonElement | null>;
    onOpen: () => void;
  };
  maximize: {
    maximized: boolean;
    disabled: boolean;
    onToggle: () => void;
    title?: string;
  };
  clipboard: {
    ref: RefObject<HTMLButtonElement | null>;
    open: boolean;
    /** In control, with a clipboard that does not follow by itself. */
    enabled: boolean;
    onOpen: () => void;
  };
  audio: {
    show: boolean;
    active: boolean;
    connecting: boolean;
    disabled: boolean;
    /** Sound is wanted but the browser has not allowed it yet (needs a click). */
    awaitingGesture?: boolean;
    onToggle: () => void;
  };
  onReconnect: (() => void) | null;
  /** Input or control error (announced as an alert). */
  error: string;
  /** Why control is unavailable or what the stream is doing; empty when all is well. */
  note: string;
  /**
   * Maximized view: the toolbar becomes an on-demand overlay behind a corner handle, and only
   * errors stay visible. Null in the windowed layout.
   */
  immersive: ReturnType<typeof useImmersiveChrome> | null;
};

export function StreamToolbar({
  control,
  inFront,
  hint,
  keyboard,
  tools: { open: toolsOpen, triggerRef, onOpen: onOpenTools },
  maximize,
  clipboard,
  audio,
  onReconnect,
  error,
  note,
  immersive,
}: ToolbarProps) {
  return (
    <>
      {immersive && <ImmersiveHandle chrome={immersive} />}
      {error && !toolsOpen && (
        <div className={`remote-fs-alert${immersive ? "" : " is-windowed"}`}>
          <RemoteStatus error={error} note="" onReconnect={onReconnect} />
        </div>
      )}
      <div
        {...(immersive?.panel ?? {})}
        id={immersive ? IMMERSIVE_PANEL_ID : undefined}
        className={`screen-remote-tools${immersive ? " is-immersive" : ""}${immersive?.visible ? " is-revealed" : ""}`}
        aria-label="Remote input tools"
        inert={immersive ? !immersive.visible : undefined}
      >
        <div className="remote-primary-actions">
          <div className="remote-control-group">
            <PrimaryActions control={control} onReconnect={onReconnect} />
          </div>
          <ToolbarStatus control={control} note={note} hint={hint} inFront={inFront} />
          <div className="remote-quiet-tools">
            <KeyboardButton keyboard={keyboard} />
            <ClipboardButton clipboard={clipboard} />
            <AudioButton audio={audio} />
            <ReconnectButton control={control} onReconnect={onReconnect} />
            <Button
              ref={triggerRef}
              type="button"
              variant="ghost"
              data-short-label="Tools"
              aria-label="Screen tools"
              title="Screen tools"
              aria-haspopup="dialog"
              aria-expanded={toolsOpen && !clipboard.open}
              className="remote-tool"
              onClick={onOpenTools}
            >
              <MoreHorizontal aria-hidden="true" />
            </Button>
            <MaximizeButton maximize={maximize} />
          </div>
        </div>
        <KeyboardTray keyboard={keyboard} />
      </div>
    </>
  );
}

const IMMERSIVE_PANEL_ID = "remote-fullscreen-controls";

/** Small corner tab that reveals the maximized view's controls; it never covers the top edge. */
function ImmersiveHandle({ chrome }: { chrome: NonNullable<ToolbarProps["immersive"]> }) {
  return (
    <Button
      {...chrome.handle}
      type="button"
      variant="ghost"
      className={`remote-fs-handle${chrome.visible ? " is-revealed" : ""}`}
      aria-label="View controls"
      title="View controls"
      aria-expanded={chrome.visible}
      aria-controls={IMMERSIVE_PANEL_ID}
    >
      <ChevronDown aria-hidden="true" />
    </Button>
  );
}

/** Nothing to control until the picture is back, so reconnecting is the main button. */
function needsReconnect(control: ToolbarProps["control"]): boolean {
  return !control.allowed && !control.active;
}

/** Beside the controls: what is in the way, or else the app that is open. */
function ToolbarStatus({
  control,
  note,
  hint,
  inFront,
}: Pick<ToolbarProps, "control" | "note" | "hint" | "inFront">) {
  const status = [control.busy ? "Someone else is controlling" : note, hint]
    .filter(Boolean)
    .join(" ");
  const showApp = !status && Boolean(inFront);
  return (
    <>
      <p className={showApp ? "sr-only" : "remote-session-status"} role="status" aria-live="polite">
        {status}
      </p>
      {showApp ? <div className="remote-session-status">{inFront}</div> : null}
    </>
  );
}

/** For when control still works but something went wrong; otherwise it is the main button. */
function ReconnectButton({ control, onReconnect }: Pick<ToolbarProps, "control" | "onReconnect">) {
  if (!onReconnect || needsReconnect(control)) return null;
  return (
    <Button
      type="button"
      variant="ghost"
      data-short-label="Reconnect"
      aria-label="Reconnect"
      title="Reconnect"
      className="remote-tool"
      onClick={onReconnect}
    >
      <RefreshCw aria-hidden="true" />
    </Button>
  );
}

function PrimaryActions({ control, onReconnect }: Pick<ToolbarProps, "control" | "onReconnect">) {
  if (onReconnect && needsReconnect(control))
    return (
      <Button type="button" className="remote-control-button" onClick={onReconnect}>
        <RefreshCw aria-hidden="true" />
        <span>Reconnect</span>
      </Button>
    );
  if (!control.possible) return null;
  return (
    <>
      <ControlButton control={control} />
      <FullscreenControlButton control={control} />
    </>
  );
}

function ControlButton({ control }: Pick<ToolbarProps, "control">) {
  const controlLabel = control.active
    ? "Release control"
    : control.acquiring
      ? "Requesting control"
      : "Take control";
  return (
    <Button
      type="button"
      variant={control.active ? "secondary" : "default"}
      data-short-label={control.active ? "Release" : control.acquiring ? "Wait…" : "Control"}
      className={`remote-control-button${control.active ? " is-controlling" : ""}`}
      aria-label={controlLabel}
      aria-pressed={control.active}
      title={controlLabel}
      disabled={!control.allowed || control.acquiring}
      onClick={control.onToggle}
    >
      <MousePointer2 aria-hidden="true" />
      <span>
        {control.active ? "Release control" : control.acquiring ? "Requesting…" : "Take control"}
      </span>
    </Button>
  );
}

/** Takes control and goes fullscreen from one click, where the fullscreen button does not already. */
function FullscreenControlButton({ control }: Pick<ToolbarProps, "control">) {
  if (control.active || control.fullscreenActive || control.fullscreenTakesControl) return null;
  return (
    <Button
      type="button"
      variant="outline"
      data-short-label="Full control"
      className="remote-control-button"
      aria-label="Control in fullscreen"
      title="Take control and go fullscreen"
      disabled={!control.allowed || control.acquiring}
      onClick={control.onFullscreen}
    >
      <Maximize2 aria-hidden="true" />
      <span>Fullscreen control</span>
    </Button>
  );
}

function KeyboardButton({ keyboard }: Pick<ToolbarProps, "keyboard">) {
  if (!keyboard.enabled) return null;
  return (
    <Button
      type="button"
      variant={keyboard.open ? "secondary" : "ghost"}
      data-short-label="Keyboard"
      aria-label="Software keyboard"
      title="Software keyboard"
      aria-expanded={keyboard.open}
      className="remote-tool"
      onClick={keyboard.onToggle}
    >
      <Keyboard aria-hidden="true" />
    </Button>
  );
}

function KeyboardTray({
  keyboard: { open, enabled, ref, onText },
}: Pick<ToolbarProps, "keyboard">) {
  if (!open) return null;
  return (
    <div className="remote-keyboard-tray">
      <RemoteSoftwareKeyboard ref={ref} enabled={enabled} onText={onText} />
    </div>
  );
}

function ClipboardButton({
  clipboard: { ref, open, enabled, onOpen },
}: Pick<ToolbarProps, "clipboard">) {
  if (!enabled) return null;
  return (
    <Button
      ref={ref}
      type="button"
      variant="ghost"
      data-short-label="Clipboard"
      aria-label="Clipboard"
      title="Clipboard"
      aria-haspopup="dialog"
      aria-expanded={open}
      className="remote-tool"
      onClick={onOpen}
    >
      <Clipboard aria-hidden="true" />
    </Button>
  );
}

function AudioButton({ audio }: Pick<ToolbarProps, "audio">) {
  if (!audio.show) return null;
  const text = audio.connecting ? "Connecting…" : audio.active ? "Sound on" : "Sound off";
  const title = audio.awaitingGesture ? "Click to enable sound" : undefined;
  const label = audio.connecting
    ? "Cancel desktop audio"
    : audio.active
      ? "Mute desktop audio"
      : "Hear desktop audio";
  return (
    <Button
      type="button"
      variant={audio.active ? "secondary" : "ghost"}
      data-short-label={text}
      aria-label={label}
      aria-pressed={audio.active}
      title={title ?? label}
      disabled={audio.disabled}
      className="remote-tool"
      onClick={audio.onToggle}
    >
      {audio.active ? <Volume2 aria-hidden="true" /> : <VolumeX aria-hidden="true" />}
    </Button>
  );
}

function MaximizeButton({ maximize }: Pick<ToolbarProps, "maximize">) {
  const maximizeLabel = maximize.maximized ? "Exit fullscreen" : "Fullscreen";
  return (
    <Button
      type="button"
      variant="ghost"
      data-short-label={maximize.maximized ? "Exit" : "Fullscreen"}
      aria-label={maximizeLabel}
      title={maximize.title ?? maximizeLabel}
      disabled={maximize.disabled}
      className="remote-tool"
      onClick={maximize.onToggle}
    >
      {maximize.maximized ? <Minimize2 aria-hidden="true" /> : <Maximize2 aria-hidden="true" />}
    </Button>
  );
}
