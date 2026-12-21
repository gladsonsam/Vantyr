import { RemoteStatus } from "./RemoteStatus";
import type { RefObject } from "react";
import { Volume2, VolumeX } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import type { MonitorInfo } from "@/api/types";
import {
  STREAM_PRESET_OPTIONS,
  monitorLabel,
  type StreamPreset,
} from "@/features/remote/lib/streamPresets";
import type { TouchAction, TouchMode } from "@/features/remote/lib/remoteTouch";
import { RemoteClipboardPanel } from "./RemoteClipboardPanel";
import { RemoteToolGroup, RemoteToolsSheet } from "./RemoteToolsSheet";

const REMOTE_KEYS: [label: string, key: string][] = [
  ["Tab", "tab"],
  ["Esc", "escape"],
  ["Enter", "enter"],
  ["←", "arrowleft"],
  ["↑", "arrowup"],
  ["↓", "arrowdown"],
  ["→", "arrowright"],
];

/** Native selects stay native inside the modal dialog; styled with the same tokens as ui/Input. */
const SELECT_CLASS =
  "h-9 w-full min-w-0 rounded-lg border border-input bg-input/30 px-2.5 text-sm text-foreground outline-none transition-colors focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:cursor-not-allowed disabled:opacity-50";

/** "More tools": gestures, clipboard, remote keys, view & stream, audio & notification, help. */
type StreamToolsProps = {
  triggerRef: RefObject<HTMLButtonElement | null>;
  onClose: () => void;
  /** Error (alert) or connection note (status) shown at the top. */
  message: { text: string; alert: boolean };
  control: {
    agentId: string;
    inputEnabled: boolean;
    pointerEnabled: boolean;
    leaseToken: string | null;
  };
  touch: {
    mode: TouchMode;
    action: TouchAction;
    onMode: (mode: TouchMode) => void;
    onAction: (action: TouchAction) => void;
  };
  clipboard: { open: boolean; supported: boolean; onToggle: () => void };
  onKey: (key: string) => void;
  onClipboardShortcut: (key: "c" | "v") => void;
  view: {
    enabled: boolean;
    zoom: number;
    onZoomIn: () => void;
    onZoomOut: () => void;
    onFit: () => void;
  };
  stream: {
    disabled: boolean;
    preset: StreamPreset;
    onPreset: (preset: StreamPreset) => void;
    monitors: MonitorInfo[] | null;
    selectedMonitor: number;
    onMonitor: (index: number) => void;
    onReconnect: (() => void) | null;
  };
  audio: {
    show: boolean;
    disabled: boolean;
    active: boolean;
    onToggle: () => void;
    note?: string;
  };
  onNotify: (() => void) | null;
  activeApp?: string;
  /** Whether going fullscreen also takes control. */
  fullscreenControl: { enabled: boolean; onChange: (enabled: boolean) => void };
};

export function StreamToolsSheet({
  triggerRef,
  onClose,
  message,
  control,
  touch,
  clipboard,
  onKey,
  onClipboardShortcut,
  view,
  stream,
  audio,
  onNotify,
  activeApp,
  fullscreenControl,
}: StreamToolsProps) {
  const { agentId, inputEnabled, pointerEnabled, leaseToken } = control;
  return (
    <RemoteToolsSheet triggerRef={triggerRef} onClose={onClose}>
      <RemoteStatus
        error={message.alert ? message.text : ""}
        note={message.alert ? "" : message.text}
        onReconnect={stream.onReconnect}
      />
      <section className="remote-tool-group">
        <Button
          type="button"
          variant="ghost"
          className="remote-tool-group-toggle"
          aria-expanded={clipboard.open}
          onClick={clipboard.onToggle}
        >
          Text clipboard
          <span aria-hidden="true">{clipboard.open ? "−" : "+"}</span>
        </Button>
        {clipboard.open && (
          <div className="remote-tool-group-content">
            {inputEnabled && leaseToken ? (
              <RemoteClipboardPanel
                key={`${agentId}:${leaseToken}`}
                agentId={agentId}
                controlToken={leaseToken}
                supported={clipboard.supported}
              />
            ) : (
              <p role="status">Take control to use the clipboard.</p>
            )}
          </div>
        )}
      </section>
      <RemoteToolGroup title="Pointer & gestures">
        <div className="remote-tool-fields">
          <label>
            Touch mode{" "}
            <select
              className={SELECT_CLASS}
              aria-label="Touch mode"
              value={touch.mode}
              onChange={(event) => touch.onMode(event.target.value as TouchMode)}
            >
              <option value="direct">Direct touch</option>
              <option value="trackpad">Trackpad</option>
            </select>
          </label>
          <label>
            Touch action{" "}
            <select
              className={SELECT_CLASS}
              aria-label="Touch action"
              value={touch.action}
              onChange={(event) => touch.onAction(event.target.value as TouchAction)}
            >
              <option value="tap" disabled={!pointerEnabled}>
                Tap / move pointer
              </option>
              <option value="right" disabled={!pointerEnabled}>
                Right click
              </option>
              <option value="drag" disabled={!pointerEnabled}>
                Drag
              </option>
              <option value="scroll" disabled={!inputEnabled}>
                Scroll
              </option>
              <option value="pan">Pan local view</option>
            </select>
          </label>
        </div>
        <p className="remote-tool-hint">Trackpad: swipe moves, tap clicks.</p>
      </RemoteToolGroup>
      <RemoteToolGroup title="Remote keys">
        <div className="remote-tool-buttons">
          <Button
            variant="outline"
            type="button"
            disabled={!inputEnabled}
            onClick={() => onClipboardShortcut("c")}
          >
            Copy selection on device
          </Button>
          <Button
            variant="outline"
            type="button"
            disabled={!inputEnabled}
            onClick={() => onClipboardShortcut("v")}
          >
            Paste device clipboard
          </Button>
        </div>
        <div className="remote-shortcuts">
          {REMOTE_KEYS.map(([label, key]) => (
            <Button
              variant="outline"
              key={key}
              type="button"
              disabled={!inputEnabled}
              aria-label={`Remote ${key}`}
              onClick={() => onKey(key)}
            >
              {label}
            </Button>
          ))}
        </div>
      </RemoteToolGroup>
      <RemoteToolGroup title="View & stream">
        <div className="remote-tool-buttons">
          <Button
            variant="outline"
            type="button"
            aria-label="Zoom in locally"
            disabled={!view.enabled || view.zoom >= 4}
            onClick={view.onZoomIn}
          >
            Zoom +
          </Button>
          <Button
            variant="outline"
            type="button"
            aria-label="Zoom out locally"
            disabled={!view.enabled || view.zoom <= 1}
            onClick={view.onZoomOut}
          >
            Zoom −
          </Button>
          <Button variant="outline" type="button" onClick={view.onFit}>
            Fit view ({view.zoom}×)
          </Button>
        </div>
        <div className="remote-tool-fields">
          <label>
            Stream quality{" "}
            <select
              className={SELECT_CLASS}
              aria-label="Stream quality"
              disabled={stream.disabled}
              value={stream.preset}
              onChange={(event) => stream.onPreset(event.target.value as StreamPreset)}
            >
              {STREAM_PRESET_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
          {stream.monitors && (
            <label>
              Monitor{" "}
              <select
                className={SELECT_CLASS}
                aria-label="Monitor"
                disabled={stream.disabled}
                value={stream.selectedMonitor}
                onChange={(event) => stream.onMonitor(Number(event.target.value))}
              >
                {stream.monitors.map((monitor, index) => (
                  <option
                    key={
                      monitor.index ??
                      `${monitor.name}:${monitor.x}:${monitor.y}:${monitor.primary}`
                    }
                    value={index}
                  >
                    {monitorLabel(monitor, index)}
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>
        <p className="remote-tool-hint">
          {STREAM_PRESET_OPTIONS.find((option) => option.value === stream.preset)?.description}
        </p>
        {stream.onReconnect && (
          <Button variant="outline" type="button" onClick={stream.onReconnect}>
            Reconnect live view
          </Button>
        )}
      </RemoteToolGroup>
      <RemoteToolGroup title="Fullscreen">
        <div className="remote-tool-buttons">
          <Button
            variant="outline"
            type="button"
            aria-pressed={fullscreenControl.enabled}
            onClick={() => fullscreenControl.onChange(!fullscreenControl.enabled)}
          >
            Fullscreen also takes control: {fullscreenControl.enabled ? "On" : "Off"}
          </Button>
        </div>
      </RemoteToolGroup>
      <AudioTools audio={audio} onNotify={onNotify} />
      <RemoteToolGroup title="Help">
        <p className="remote-tool-hint">Pan and zoom only change your view.</p>
        <p className="remote-tool-hint">
          Use Clipboard to bring copied device text back to this browser. Ctrl+Alt+Del is
          unavailable.
        </p>
        {activeApp && <p className="remote-tool-hint">Active app: {activeApp}</p>}
      </RemoteToolGroup>
    </RemoteToolsSheet>
  );
}

function AudioTools({ audio, onNotify }: Pick<StreamToolsProps, "audio" | "onNotify">) {
  return (
    <RemoteToolGroup title="Audio & notification">
      <div className="remote-tool-buttons">
        {audio.show && (
          <Button
            variant="outline"
            type="button"
            disabled={audio.disabled}
            aria-pressed={audio.active}
            onClick={audio.onToggle}
          >
            {audio.active ? (
              <Volume2 size={17} aria-hidden="true" />
            ) : (
              <VolumeX size={17} aria-hidden="true" />
            )}
            {audio.active ? "Mute desktop audio" : "Hear desktop audio"}
          </Button>
        )}
        <Button variant="outline" type="button" disabled={!onNotify} onClick={() => onNotify?.()}>
          Send notification
        </Button>
      </div>
      {audio.note && <p className="remote-tool-hint">{audio.note}</p>}
    </RemoteToolGroup>
  );
}
