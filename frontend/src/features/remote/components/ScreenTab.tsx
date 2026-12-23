import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
  type Dispatch,
  type SetStateAction,
} from "react";
import { onSessionExpired } from "@/api/sessionExpiry";
import type { AgentInfo, DashboardRole } from "@/api/types";
import { useWsEvent } from "@/app/providers/useWsEvent";
import {
  capabilityAvailable,
  capabilityFullySupported,
  capabilityStatus,
  type CapabilityKey,
} from "@/features/agent-detail/lib/agentCapabilities";
import { useDeviceModuleGrants } from "@/features/agent-settings/useDeviceModuleGrants";
import { useClipboardSync } from "@/features/remote/hooks/useClipboardSync";
import { useDesktopAudio } from "@/features/remote/hooks/useDesktopAudio";
import { useDesktopUpload } from "@/features/remote/hooks/useDesktopUpload";
import { useFullscreen } from "@/features/remote/hooks/useFullscreen";
import { useImmersiveChrome } from "@/features/remote/hooks/useImmersiveChrome";
import type { DisplayedRemoteFrame } from "@/features/remote/hooks/useMjpegFrames";
import { useRemoteControlLease } from "@/features/remote/hooks/useRemoteControlLease";
import { useRemoteKeyboardCapture } from "@/features/remote/hooks/useKeyboardLock";
import { useRemoteInput } from "@/features/remote/hooks/useRemoteInput";
import { RECONNECT_GRACE_MS, useAtMost } from "@/features/remote/hooks/useAtMost";
import { useScreenStream } from "@/features/remote/hooks/useScreenStream";
import { useWaitTimeout } from "@/features/remote/hooks/useWaitTimeout";
import {
  useFullscreenControlPreference,
  useSoundPreference,
} from "@/features/remote/hooks/useSoundPreference";
import type { StreamPreset } from "@/features/remote/lib/streamPresets";
import { NotificationDialog } from "./NotificationDialog";
import type { RemoteKeyboardHandle } from "./RemoteSoftwareKeyboard";
import type { DevicePicture } from "@/features/devices/lib/devicePicture";
import { ScreenViewport } from "./ScreenViewport";
import { StreamToolbar } from "./StreamToolbar";
import { StreamToolsSheet, type SystemKey } from "./StreamToolsSheet";
import "./screen-remote.css";

/** A stream that has shown nothing by now is not going to. */
const FIRST_PICTURE_MS = 12_000;
/** A device that reconnects sooner than this needs no mention. */
const QUIET_RECONNECT_MS = 2000;
const LIVE_SCREEN_OFF =
  "Live screen is off on this device. Turn it on in the Vantyr app there (Settings → Modules).";

const SYSTEM_KEYS: Record<SystemKey, Record<string, unknown>[]> = {
  "ctrl-alt-del": [{ type: "CtrlAltDel" }],
  windows: keyCombination("MetaLeft"),
  "alt-tab": keyCombination("AltLeft", "Tab"),
  "task-manager": keyCombination("ControlLeft", "ShiftLeft", "Escape"),
};

interface ScreenTabProps {
  agentId: string;
  sendWsMessage: (msg: unknown) => void;
  dashboardRole: DashboardRole | null;
  /** When false, the MJPEG request is not started (tab hidden / navigated away). */
  streamActive: boolean;
  online: boolean;
  agentInfo?: AgentInfo | null;
  /** A still of this screen to show until the live picture arrives. */
  still?: { picture: DevicePicture; name: string };
  /** What is on the screen, shown beside the controls when they have nothing to say. */
  inFront?: ReactNode;
}

/**
 * Live view and remote control of an agent's desktop. Composes the stream (useScreenStream with
 * the injected frame source), the control lease, remote input, desktop audio and fullscreen,
 * and lays out the viewport, toolbar, tools sheet and notification dialog.
 */
export function ScreenTab({
  agentId,
  sendWsMessage,
  dashboardRole,
  streamActive,
  online: reachable,
  agentInfo,
  still,
  inFront,
}: ScreenTabProps) {
  const beforeDisplayRef = useRef<(frame: DisplayedRemoteFrame | null) => void>(() => {});
  const onBeforeDisplay = useCallback(
    (frame: DisplayedRemoteFrame | null) => beforeDisplayRef.current(frame),
    [],
  );
  const containerRef = useRef<HTMLDivElement>(null);
  const overlayRef = useRef<HTMLDivElement>(null);
  const keyboardRef = useRef<RemoteKeyboardHandle>(null);
  const toolsTrigger = useRef<HTMLButtonElement>(null);
  const clipboardTrigger = useRef<HTMLButtonElement>(null);

  const access = useScreenAccess({
    agentId,
    agentInfo,
    dashboardRole,
    online: reachable,
    streamActive,
  });
  const { canOperate, blockedByRole, screenAvailable, audioAvailable, liveScreenOff } = access;
  const { remoteInputAvailable, streamEnabled } = access;

  const stream = useScreenStream({
    agentId,
    streamEnabled,
    online: reachable,
    blockedByRole,
    onBeforeDisplay,
    videoEnabled: capabilityStatus(agentInfo, "screen_h264") === "supported",
  });
  const { source, frames, holding, stalled: isStalled, monitorIndex } = stream;
  // Everything around the picture stays as it is while the device only reconnects.
  const online = reachable || holding;
  const quiet = useAtMost(holding, QUIET_RECONNECT_MS);
  const {
    showNotificationModal,
    setShowNotificationModal,
    toolsOpen,
    setToolsOpen,
    clipboardTriggerUsed,
    setClipboardTriggerUsed,
    clipboardOpen,
    setClipboardOpen,
    keyboardOpen,
    setKeyboardOpen,
  } = useRemotePanels(
    `${agentId}:${monitorIndex}`,
    `${streamActive}:${online}`,
    streamActive && online,
  );
  const {
    fullscreen,
    pseudoFs,
    toggle: toggleMaximized,
  } = useFullscreen(containerRef, streamEnabled);
  const verifiedFrame = frames.verified;
  const remoteControlAllowed = [
    reachable,
    streamEnabled,
    canOperate,
    remoteInputAvailable,
    verifiedFrame,
    !isStalled,
  ].every(Boolean);
  const lease = useRemoteControlLease(agentId, remoteControlAllowed, sendWsMessage, {
    captureSession: stream.session || null,
    getCaptureStamp: frames.leaseStamp,
  });
  const inputEnabled = lease.token !== null;
  // Signing in, locking and admin prompts change the screen, and control is asked for again.
  const controlling = useSteadyControl(
    inputEnabled,
    [lease.kept, canOperate, streamEnabled].every(Boolean),
  );
  const { release: releaseLease, pause: pauseLease } = lease;
  const keyboardCapture = useRemoteKeyboardCapture({
    controlling,
    canControl: remoteControlAllowed,
    nativeFullscreen: fullscreen,
    pseudoFs,
  });
  const clipboard = useClipboardSync(agentId, lease.token, access.clipboardSync);
  const desktopUpload = useDesktopUpload(agentId, sendWsMessage, access.desktopUpload);
  const input = useRemoteInput({
    agentId,
    sendWsMessage,
    leaseToken: lease.token,
    inputEnabled,
    controlling,
    frames,
    monitorIndex,
    overlayRef,
    containerRef,
    keyboardRef,
    beforeDisplayRef,
    layout: { fullscreen, pseudoFs, aspectRatio: stream.aspectRatio },
    onScreenGesture: keyboardCapture.retry,
    physicalKeys: supports(agentInfo, "remote_keyboard"),
    clipboard,
    onFiles: desktopUpload.upload,
  });
  const blockInput = useBlockInput(
    agentId,
    supports(agentInfo, "block_input"),
    lease.token,
    input.ctrl,
  );
  const { ctrl, releaseHeldInput, setInputError, touchAction } = input;
  const pointerEnabled = inputEnabled && frames.verified;
  const audio = useDesktopAudio({
    agentId,
    online: reachable,
    enabled: [source.audio, canOperate, audioAvailable, streamActive].every(Boolean),
  });
  const maximized = fullscreen || pseudoFs;
  const sound = useSoundPreference(
    audio,
    // Looking at a device must not play its sound; being at its screen may.
    [
      source.audio,
      canOperate,
      audioAvailable,
      streamActive,
      reachable,
      verifiedFrame,
      controlling || maximized,
    ].every(Boolean),
  );
  const neverArrived = useNeverArrived(
    agentId,
    stream,
    [streamEnabled, online, !blockedByRole].every(Boolean),
  );
  const failed = !holding && (frames.failed || neverArrived);
  const [fullscreenControl, setFullscreenControl] = useFullscreenControlPreference();

  const { abort: abortStream, changePreset, changeMonitor } = stream;
  const applyStreamPreset = useCallback(
    (next: StreamPreset) => {
      // Tuning updates the running capture through POST. Stopping here leaves
      // the same session URL mounted with a cancelled transport forever.
      changePreset(next);
    },
    [changePreset],
  );
  const applyMonitor = useCallback(
    (next: number) => {
      abortStream();
      // The server switches displays only while nobody has control; it comes back on the new one.
      pauseLease();
      changeMonitor(next);
    },
    [abortStream, pauseLease, changeMonitor],
  );
  const reconnectStream = () => {
    abortStream();
    pauseLease();
    setInputError("");
    stream.restart();
  };

  const { disable: disableInput } = input;
  useRemoteInputRejection(agentId, disableInput, lease.refused, setInputError);

  useReleaseOnSessionExpiry(disableInput, releaseLease, setClipboardOpen);
  useViewportHeight(containerRef);

  const sendNotification = (title: string, message: string) => {
    if (!input.enabledNow()) return false;
    ctrl({ type: "Notify", title, message });
    return true;
  };

  const connectionNote = remoteConnectionNote({
    holding,
    quiet,
    blockedByRole,
    online,
    screenAvailable,
    liveScreenOff,
    streamEnabled,
    neverArrived,
    frames,
    isStalled,
    canOperate,
    verifiedFrame,
    remoteInputAvailable,
  });
  const controlError = input.inputError || lease.error;
  const errorText = controlError || audio.error;

  const canReconnect = [
    [failed, isStalled, controlError].some(Boolean),
    online,
    streamEnabled,
    !blockedByRole,
  ].every(Boolean);
  const remoteTools = (
    <ScreenTools
      agentId={agentId}
      agentInfo={agentInfo}
      stream={stream}
      lease={lease}
      input={input}
      blockInput={blockInput}
      audio={audio}
      sound={sound}
      fullscreenControl={{
        enabled: fullscreenControl,
        onChange: setFullscreenControl,
      }}
      inputEnabled={inputEnabled}
      controlling={controlling}
      clipboardSync={access.clipboardSync}
      pointerEnabled={pointerEnabled}
      remoteControlAllowed={remoteControlAllowed && !lease.reconnectRequired}
      audioAvailable={audioAvailable}
      canOperate={canOperate}
      online={online}
      blockedByRole={blockedByRole}
      streamEnabled={streamEnabled}
      maximized={maximized}
      onMaximize={() => toggleMaximized(releaseHeldInput)}
      shortcutHint={keyboardCapture.hint}
      fullscreenTitle={keyboardCapture.fullscreenTitle}
      toolsTrigger={toolsTrigger}
      clipboardTrigger={clipboardTrigger}
      keyboardRef={keyboardRef}
      overlayRef={overlayRef}
      panels={{
        showNotificationModal,
        toolsOpen,
        keyboardOpen,
        clipboardOpen,
        clipboardTriggerUsed,
        setToolsOpen,
        setKeyboardOpen,
        setClipboardOpen,
        setClipboardTriggerUsed,
        setShowNotificationModal,
      }}
      canReconnect={canReconnect}
      connectionNote={connectionNote}
      errorText={errorText}
      applyStreamPreset={applyStreamPreset}
      applyMonitor={applyMonitor}
      reconnectStream={reconnectStream}
      controllable={canOperate && remoteInputAvailable}
      inFront={inFront}
    />
  );

  return (
    <ScreenViewport
      agentId={agentId}
      containerRef={containerRef}
      onFocusLeave={releaseHeldInput}
      frames={frames}
      streamEnabled={streamEnabled}
      frameVisible={stream.pictureVisible}
      online={online}
      aspectRatio={stream.aspectRatio}
      fullscreen={fullscreen}
      pseudoFs={pseudoFs}
      transform={`translate(${input.pan.x}px, ${input.pan.y}px) scale(${input.zoom})`}
      placeholder={remotePlaceholder({
        online,
        screenAvailable,
        liveScreenOff,
        streamError: stream.error || neverArrived,
        streamEnabled,
        screenStatus: capabilityStatus(agentInfo, "screen_capture"),
      })}
      still={still}
      failed={failed}
      input={{
        show: showInputOverlay(streamEnabled, controlling, touchAction),
        overlayRef,
        handlers: input.overlayHandlers,
        label: remoteInputLabel(controlling),
        showCursor: showTrackpadCursor(input.touchMode, input.cursorPreview),
        cursorRef: input.cursorMarkerRef,
      }}
      note={desktopUpload.note}
    >
      {remoteTools}
      <NotificationDialog
        open={showNotificationModal}
        onOpenChange={setShowNotificationModal}
        containerRef={containerRef}
        canSend={inputEnabled}
        onSend={sendNotification}
      />
    </ScreenViewport>
  );
}

function keyCombination(...codes: string[]) {
  return [
    ...codes.map((code) => ({ type: "KeyDown", code })),
    ...[...codes].reverse().map((code) => ({ type: "KeyUp", code })),
  ];
}

function systemKeys(info: AgentInfo | null | undefined): "windows" | "other" | null {
  if (!supports(info, "remote_keyboard")) return null;
  return capabilityStatus(info, "platform")?.toLowerCase() === "linux" ? "other" : "windows";
}

function controlState(
  lease: ReturnType<typeof useRemoteControlLease>,
  controlling: boolean,
  allowed: boolean,
) {
  return {
    active: controlling,
    acquiring: lease.acquiring && !controlling,
    allowed: allowed || controlling,
    busy: /another viewer|owns remote control/i.test(lease.error),
  };
}

/** The panel is for moving text by hand, where the two clipboards are not kept the same. */
function needsClipboardPanel(controlling: boolean, clipboardSync: boolean): boolean {
  // Browsers offer theirs to secure pages only.
  return controlling && !(clipboardSync && "clipboard" in navigator);
}

/** Whether the device says it can do this; older ones do not know the newer things. */
function supports(info: AgentInfo | null | undefined, key: CapabilityKey): boolean {
  return capabilityStatus(info, key)?.toLowerCase() === "supported";
}

/** Keeps the device's own mouse and keyboard blocked for as long as it is controlled. */
function useBlockInput(
  agentId: string,
  supported: boolean,
  token: string | null,
  ctrl: (cmd: Record<string, unknown>) => void,
) {
  const [blockedOn, setBlockedOn] = useState<string | null>(null);
  const enabled = blockedOn === agentId;
  const change = (next: boolean) => {
    setBlockedOn(next ? agentId : null);
    if (!next) ctrl({ type: "BlockInput", enabled: false });
  };
  useEffect(() => {
    // The device unblocks whenever control ends, so ask again each time it comes back.
    if (supported && enabled && token) ctrl({ type: "BlockInput", enabled: true });
  }, [supported, enabled, token, ctrl]);
  return supported ? { enabled, onChange: change } : null;
}

/** In control, or about to be again after having had it. */
function useSteadyControl(inputEnabled: boolean, kept: boolean): boolean {
  const regaining = useAtMost(kept && !inputEnabled, RECONNECT_GRACE_MS);
  return inputEnabled || regaining;
}

/** The stream claims to be running but has shown nothing for too long. */
function useNeverArrived(
  agentId: string,
  { session, streaming, frames }: ReturnType<typeof useScreenStream>,
  expected: boolean,
): boolean {
  const hasPicture = streaming || frames.selfLive || frames.failed;
  return useWaitTimeout(`${agentId}:${session}`, expected && !hasPicture, FIRST_PICTURE_MS);
}

/** What this person and this device allow. */
function useScreenAccess({
  agentId,
  agentInfo,
  dashboardRole,
  online,
  streamActive,
}: {
  agentId: string;
  agentInfo: AgentInfo | null | undefined;
  dashboardRole: DashboardRole | null;
  online: boolean;
  streamActive: boolean;
}) {
  const canOperate = isOperator(dashboardRole);
  // Viewers may watch; control, keyboard and desktop audio stay operator-only.
  const blockedByRole = !canOperate && dashboardRole !== "viewer";
  const screenAvailable = capabilityAvailable(agentInfo, "screen_capture");
  const audioAvailable = capabilityAvailable(agentInfo, "audio_capture");
  const grants = useDeviceModuleGrants(agentId, canOperate && online);
  // The server refuses a stream the device hasn't granted, so don't start one that can only fail.
  const liveScreenOff = grants.granted("live_screen") === false;
  const remoteInputAvailable = remoteInputAllowed(agentInfo, grants.granted("remote_input"));
  const streamEnabled = streamActive && screenAvailable && !liveScreenOff;
  const clipboardSync =
    supports(agentInfo, "clipboard") &&
    supports(agentInfo, "clipboard_sync") &&
    grants.granted("clipboard") !== false;
  const desktopUpload =
    canOperate && supports(agentInfo, "desktop_upload") && grants.granted("files") !== false;
  return {
    canOperate,
    blockedByRole,
    screenAvailable,
    audioAvailable,
    liveScreenOff,
    remoteInputAvailable,
    streamEnabled,
    clipboardSync,
    desktopUpload,
  };
}

function remoteConnectionNote({
  holding,
  quiet,
  blockedByRole,
  online,
  screenAvailable,
  liveScreenOff,
  streamEnabled,
  neverArrived,
  frames,
  isStalled,
  canOperate,
  verifiedFrame,
  remoteInputAvailable,
}: {
  /** The last picture is up while the device reconnects; `quiet` while that is not worth a word. */
  holding: boolean;
  quiet: boolean;
  blockedByRole: boolean;
  online: boolean;
  screenAvailable: boolean;
  liveScreenOff: boolean;
  streamEnabled: boolean;
  neverArrived: boolean;
  frames: { failed: boolean; failureReason?: string; connecting: boolean };
  isStalled: boolean;
  canOperate: boolean;
  verifiedFrame: boolean;
  remoteInputAvailable: boolean;
}): string {
  if (holding) return quiet ? "" : "Reconnecting…";
  return blockedByRole
    ? "Sign-in access required."
    : !online
      ? "Device offline."
      : !screenAvailable
        ? "Live desktop unavailable."
        : liveScreenOff
          ? LIVE_SCREEN_OFF
          : !streamEnabled
            ? "Live view paused."
            : frames.failed
              ? frames.failureReason
                ? `Live view stopped. ${frames.failureReason.replace(/\.?$/, ".")}`
                : "Live view disconnected."
              : neverArrived
                ? "" // The picture itself says so.
                : frames.connecting
                  ? "Connecting…"
                  : isStalled
                    ? "The picture has frozen."
                    : !canOperate
                      ? "" // A viewer has no control button to explain.
                      : !verifiedFrame
                        ? "View only: this picture can’t be controlled."
                        : !remoteInputAvailable
                          ? "View only: turn on remote control on the device."
                          : "";
}

function isOperator(role: DashboardRole | null): boolean {
  return role === "operator" || role === "admin";
}
function remoteInputAllowed(
  info: AgentInfo | null | undefined,
  granted: boolean | null | undefined,
): boolean {
  return (
    capabilityFullySupported(info, "remote_input") &&
    capabilityStatus(info, "remote_input")?.toLowerCase() === "supported" &&
    granted !== false
  );
}
function toggleDesktopAudio(audio: {
  active: boolean;
  connecting: boolean;
  stop: () => void;
  start: () => Promise<void>;
}): void {
  if (audio.active || audio.connecting) audio.stop();
  else void audio.start();
}
function remoteInputLabel(controlling: boolean): string {
  return controlling
    ? "Remote control — click, drag, scroll and type to control the remote machine"
    : "Pan local screen view";
}
function remotePlaceholder({
  online,
  screenAvailable,
  liveScreenOff,
  streamError,
  streamEnabled,
  screenStatus,
}: {
  online: boolean;
  screenAvailable: boolean;
  liveScreenOff: boolean;
  streamError: boolean;
  streamEnabled: boolean;
  screenStatus: string | null | undefined;
}) {
  const title = online
    ? !screenAvailable
      ? "Live desktop unavailable"
      : liveScreenOff
        ? "Live screen is off on this device"
        : streamError
          ? "Couldn’t reach the screen"
          : streamEnabled
            ? "Connecting…"
            : "Live view paused"
    : "Device offline";
  const detail = !screenAvailable
    ? `Screen capture is ${(screenStatus ?? "unsupported").replace(/_/g, " ")}.`
    : liveScreenOff && online
      ? "Turn it on in the Vantyr app there (Settings → Modules)."
      : undefined;
  return { title, detail };
}
interface ScreenToolsProps {
  agentId: string;
  agentInfo?: AgentInfo | null;
  stream: ReturnType<typeof useScreenStream>;
  lease: ReturnType<typeof useRemoteControlLease>;
  input: ReturnType<typeof useRemoteInput>;
  /** The two clipboards are kept the same while in control. */
  clipboardSync: boolean;
  blockInput: ReturnType<typeof useBlockInput>;
  audio: ReturnType<typeof useDesktopAudio>;
  sound: ReturnType<typeof useSoundPreference>;
  /** "Fullscreen also takes control" setting. */
  fullscreenControl: { enabled: boolean; onChange: (enabled: boolean) => void };
  inputEnabled: boolean;
  /** In control, or getting it back after the screen changed. */
  controlling: boolean;
  pointerEnabled: boolean;
  remoteControlAllowed: boolean;
  audioAvailable: boolean;
  canOperate: boolean;
  online: boolean;
  blockedByRole: boolean;
  streamEnabled: boolean;
  maximized: boolean;
  onMaximize: () => void;
  shortcutHint: string;
  fullscreenTitle?: string;
  toolsTrigger: RefObject<HTMLButtonElement | null>;
  clipboardTrigger: RefObject<HTMLButtonElement | null>;
  keyboardRef: RefObject<RemoteKeyboardHandle | null>;
  /** The desktop input layer; Escape from the maximized toolbar returns focus here. */
  overlayRef: RefObject<HTMLDivElement | null>;
  panels: {
    showNotificationModal: boolean;
    toolsOpen: boolean;
    keyboardOpen: boolean;
    clipboardOpen: boolean;
    clipboardTriggerUsed: boolean;
    setToolsOpen: Dispatch<SetStateAction<boolean>>;
    setKeyboardOpen: Dispatch<SetStateAction<boolean>>;
    setClipboardOpen: Dispatch<SetStateAction<boolean>>;
    setClipboardTriggerUsed: Dispatch<SetStateAction<boolean>>;
    setShowNotificationModal: Dispatch<SetStateAction<boolean>>;
  };
  canReconnect: boolean;
  connectionNote: string;
  errorText: string;
  applyStreamPreset: (preset: StreamPreset) => void;
  applyMonitor: (index: number) => void;
  reconnectStream: () => void;
  /** This person and this device allow control at all. */
  controllable: boolean;
  inFront: ReactNode;
}
function ScreenTools({
  agentId,
  agentInfo,
  stream,
  lease,
  input,
  clipboardSync,
  blockInput,
  audio,
  sound,
  fullscreenControl,
  inputEnabled,
  controlling,
  pointerEnabled,
  remoteControlAllowed,
  audioAvailable,
  canOperate,
  online,
  blockedByRole,
  streamEnabled,
  maximized,
  onMaximize,
  shortcutHint,
  fullscreenTitle,
  toolsTrigger,
  clipboardTrigger,
  keyboardRef,
  overlayRef,
  panels,
  canReconnect,
  connectionNote,
  errorText,
  applyStreamPreset,
  applyMonitor,
  reconnectStream,
  controllable,
  inFront,
}: ScreenToolsProps) {
  const {
    showNotificationModal,
    toolsOpen,
    keyboardOpen,
    clipboardOpen,
    clipboardTriggerUsed,
    setToolsOpen,
    setKeyboardOpen,
    setClipboardOpen,
    setClipboardTriggerUsed,
    setShowNotificationModal,
  } = panels;
  const immersive = useImmersiveChrome({
    active: maximized,
    held: toolsOpen || keyboardOpen || clipboardOpen || showNotificationModal,
    restoreFocus: () => {
      overlayRef.current?.focus();
      return Boolean(overlayRef.current) && document.activeElement === overlayRef.current;
    },
  });
  const { source, monitorIndex } = stream;
  const { ctrl, releaseHeldInput, setInputError, setZoom, setPan, touchAction } = input;
  const closeTools = () => {
    setToolsOpen(false);
    setClipboardOpen(false);
  };
  const pressSystemKey = (key: SystemKey) => {
    releaseHeldInput();
    SYSTEM_KEYS[key].forEach((cmd) => ctrl(cmd));
    closeTools();
    // What comes next is typed there, once the sheet has given the focus back.
    window.setTimeout(() => overlayRef.current?.focus());
  };
  const toggleAudio = () => {
    // Remember the choice: stopping means "off" from now on, starting means "on".
    sound.setWanted(!(audio.active || audio.connecting));
    toggleDesktopAudio(audio);
  };
  const takeControl = () => {
    setInputError("");
    lease.acquire();
  };
  // One click: request fullscreen first (it needs the click's user activation), then ask for
  // control. If control isn't possible the view is still maximized and the reason is shown.
  const controlInFullscreen = () => {
    if (!maximized) onMaximize();
    if (controlling) return;
    if (remoteControlAllowed) takeControl();
    else setInputError(connectionNote);
  };
  const maximizeToggle = () => {
    if (!maximized && fullscreenControl.enabled && !controlling) controlInFullscreen();
    else onMaximize();
  };
  const monitorSelection = remoteMonitorSelection(agentInfo, streamEnabled, monitorIndex);
  const audioControls = remoteAudioControls(
    audio,
    source,
    canOperate,
    audioAvailable,
    online,
    sound.awaitingGesture,
  );
  // Without a stream every one of these would be a disabled button; the picture says why.
  if (!maximized && !(online && streamEnabled)) return null;
  return (
    <>
      <StreamToolbar
        hint={shortcutHint}
        inFront={inFront}
        control={{
          possible: controllable,
          ...controlState(lease, controlling, remoteControlAllowed),
          onToggle: () => {
            if (!controlling) takeControl();
            else lease.release();
          },
          onFullscreen: controlInFullscreen,
          fullscreenActive: maximized,
          fullscreenTakesControl: fullscreenControl.enabled,
        }}
        keyboard={{
          open: keyboardOpen,
          enabled: controlling,
          ref: keyboardRef,
          onToggle: () => {
            releaseHeldInput();
            setKeyboardOpen((open) => !open);
          },
          onText: input.sendText,
        }}
        tools={{
          open: toolsOpen,
          triggerRef: toolsTrigger,
          onOpen: () => {
            releaseHeldInput();
            setKeyboardOpen(false);
            setClipboardTriggerUsed(false);
            setToolsOpen(true);
          },
        }}
        maximize={{
          maximized,
          disabled: !streamEnabled,
          onToggle: maximizeToggle,
          title: fullscreenTitle,
        }}
        clipboard={{
          ref: clipboardTrigger,
          open: toolsOpen && clipboardOpen,
          enabled: needsClipboardPanel(controlling, clipboardSync),
          onOpen: () => {
            releaseHeldInput();
            setKeyboardOpen(false);
            setClipboardOpen(true);
            setClipboardTriggerUsed(true);
            setToolsOpen(true);
          },
        }}
        audio={{
          ...audioControls,
          connecting: audio.connecting,
          onToggle: toggleAudio,
        }}
        onReconnect={canReconnect ? reconnectStream : null}
        error={errorText}
        note={connectionNote}
        immersive={maximized ? immersive : null}
      />
      {toolsOpen && (
        <StreamToolsSheet
          triggerRef={clipboardTriggerUsed ? clipboardTrigger : toolsTrigger}
          onClose={closeTools}
          message={{
            text: errorText,
            alert: Boolean(errorText),
          }}
          control={{
            agentId,
            inputEnabled,
            pointerEnabled,
            leaseToken: lease.token,
          }}
          touch={{
            mode: input.touchMode,
            action: touchAction,
            onMode: (mode) => {
              releaseHeldInput();
              input.setTouchMode(mode);
              closeTools();
            },
            onAction: (action) => {
              releaseHeldInput();
              input.setTouchAction(action);
              closeTools();
            },
          }}
          clipboard={{
            open: clipboardOpen,
            supported: supports(agentInfo, "clipboard"),
          }}
          onKey={(key) => ctrl({ type: "KeyPress", key })}
          onClipboardShortcut={(key) => {
            releaseHeldInput();
            ctrl({ type: "KeyDown", key: "control" });
            ctrl({ type: "KeyChar", char: key });
            ctrl({ type: "KeyUp", key: "control" });
          }}
          systemKeys={systemKeys(agentInfo)}
          onSystemKey={pressSystemKey}
          blockInput={blockInput}
          view={{
            enabled: streamEnabled,
            zoom: input.zoom,
            onZoomIn: () => {
              releaseHeldInput();
              setZoom((value) => Math.min(4, value + 0.5));
            },
            onZoomOut: () => {
              releaseHeldInput();
              setZoom((value) => Math.max(1, value - 0.5));
              setPan({ x: 0, y: 0 });
            },
            onFit: () => {
              releaseHeldInput();
              setZoom(1);
              setPan({ x: 0, y: 0 });
            },
          }}
          stream={{
            disabled: !streamEnabled || blockedByRole,
            preset: stream.preset,
            onPreset: (preset) => {
              applyStreamPreset(preset);
              closeTools();
            },
            monitors: monitorSelection.options,
            selectedMonitor: monitorSelection.selected,
            onMonitor: (index) => {
              applyMonitor(index);
              closeTools();
            },
            onReconnect: canReconnect
              ? () => {
                  reconnectStream();
                  closeTools();
                }
              : null,
          }}
          audioNote={audioControls.note}
          fullscreenControl={fullscreenControl}
          onNotify={
            inputEnabled
              ? () => {
                  releaseHeldInput();
                  closeTools();
                  setShowNotificationModal(true);
                }
              : null
          }
        />
      )}
    </>
  );
}

function useRemoteInputRejection(
  agentId: string,
  disableInput: () => void,
  refused: (code: unknown) => boolean,
  setInputError: (error: string) => void,
) {
  useWsEvent("command_rejected", (message) => {
    if (message.agent_id !== agentId || message.module !== "remote_input") return;
    disableInput();
    if (refused(message.code)) return;
    setInputError(
      typeof message.error === "string"
        ? message.error
        : "Remote input rejected. Check module permissions.",
    );
  });
}
function useReleaseOnSessionExpiry(
  disableInput: () => void,
  releaseLease: () => void,
  setClipboardOpen: (open: boolean) => void,
) {
  useEffect(() => {
    const expire = () => {
      disableInput();
      releaseLease();
      setClipboardOpen(false);
    };
    const storage = (event: StorageEvent) => {
      if (event.key === null || event.key === "vantyr-server-settings") expire();
    };
    const unsubscribeExpiry = onSessionExpired(expire);
    window.addEventListener("storage", storage);
    return () => {
      unsubscribeExpiry();
      window.removeEventListener("storage", storage);
    };
  }, [disableInput, releaseLease, setClipboardOpen]);
}
function useViewportHeight(container: RefObject<HTMLDivElement | null>) {
  useEffect(() => {
    const viewport = window.visualViewport;
    const update = () =>
      container.current?.style.setProperty(
        "--remote-viewport-height",
        `${viewport?.height ?? window.innerHeight}px`,
      );
    update();
    viewport?.addEventListener("resize", update);
    window.addEventListener("resize", update);
    return () => {
      viewport?.removeEventListener("resize", update);
      window.removeEventListener("resize", update);
    };
  }, [container]);
}
function remoteMonitorSelection(
  info: AgentInfo | null | undefined,
  enabled: boolean,
  index: number | null,
) {
  const monitors = info?.monitors ?? [];
  const primary = Math.max(
    0,
    monitors.findIndex((m) => m.primary),
  );
  return {
    options: enabled && monitors.length > 1 ? monitors : null,
    selected: index ?? primary,
  };
}
function remoteAudioControls(
  audio: ReturnType<typeof useDesktopAudio>,
  source: ReturnType<typeof useScreenStream>["source"],
  canOperate: boolean,
  available: boolean,
  online: boolean,
  awaitingGesture: boolean,
) {
  return {
    show: available && canOperate,
    disabled: !online || !source.audio,
    active: audio.active,
    awaitingGesture,
    note: audio.error || source.audioNote,
  };
}

function showInputOverlay(enabled: boolean, inputEnabled: boolean, action: string): boolean {
  return enabled && (inputEnabled || action === "pan");
}
function showTrackpadCursor(mode: string, cursor: unknown): boolean {
  return mode === "trackpad" && Boolean(cursor);
}

/** Own transient panel state and reset it before a changed viewing scope commits. */
function useRemotePanels(sheetScope: string, streamScope: string, enabled: boolean) {
  const [showNotificationModal, setShowNotificationModal] = useState(false);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [clipboardTriggerUsed, setClipboardTriggerUsed] = useState(false);
  const [clipboardOpen, setClipboardOpen] = useState(false);
  const [keyboardOpen, setKeyboardOpen] = useState(false);
  const [previousSheet, setPreviousSheet] = useState(sheetScope);
  if (previousSheet !== sheetScope) {
    setPreviousSheet(sheetScope);
    setClipboardOpen(false);
    setToolsOpen(false);
  }
  const [previousStream, setPreviousStream] = useState(streamScope);
  if (previousStream !== streamScope) {
    setPreviousStream(streamScope);
    if (!enabled) {
      setToolsOpen(false);
      setClipboardOpen(false);
      setKeyboardOpen(false);
      setShowNotificationModal(false);
    }
  }
  return {
    showNotificationModal,
    setShowNotificationModal,
    toolsOpen,
    setToolsOpen,
    clipboardTriggerUsed,
    setClipboardTriggerUsed,
    clipboardOpen,
    setClipboardOpen,
    keyboardOpen,
    setKeyboardOpen,
  };
}
