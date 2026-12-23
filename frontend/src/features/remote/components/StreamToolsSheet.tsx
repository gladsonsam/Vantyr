import { RemoteStatus } from "./RemoteStatus";
import type { RefObject } from "react";
import { Minus, Plus } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Switch } from "@/components/common/SettingsSwitch";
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

/** Shortcuts the browser or this computer would act on itself. */
export type SystemKey = "ctrl-alt-del" | "windows" | "alt-tab" | "task-manager";

/** Native selects stay native inside the modal dialog; styled with the same tokens as ui/Input. */
const SELECT_CLASS =
  "h-9 w-full min-w-0 rounded-lg border border-input bg-input/30 px-2.5 text-sm text-foreground outline-none transition-colors focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:cursor-not-allowed disabled:opacity-50";

/** What opens from the toolbar: the clipboard on its own, or view, keys, touch and notification. */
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
  clipboard: { open: boolean; supported: boolean };
  onKey: (key: string) => void;
  onClipboardShortcut: (key: "c" | "v") => void;
  /** Ctrl+Alt+Del and the other keys this computer keeps to itself; null for older devices. */
  systemKeys: "windows" | "other" | null;
  onSystemKey: (key: SystemKey) => void;
  /** Ignore the mouse and keyboard at the device; null where that is not possible. */
  blockInput: { enabled: boolean; onChange: (enabled: boolean) => void } | null;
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
  /** Why there is no desktop sound, when that needs saying. */
  audioNote?: string;
  onNotify: (() => void) | null;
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
  systemKeys,
  onSystemKey,
  blockInput,
  view,
  stream,
  audioNote,
  onNotify,
  fullscreenControl,
}: StreamToolsProps) {
  return (
    <RemoteToolsSheet
      title={clipboard.open ? "Clipboard" : "Screen tools"}
      triggerRef={triggerRef}
      onClose={onClose}
    >
      {message.alert ? (
        <RemoteStatus error={message.text} note="" onReconnect={stream.onReconnect} />
      ) : null}
      {clipboard.open ? (
        <ClipboardTools control={control} supported={clipboard.supported} />
      ) : (
        <>
          <ViewTools
            view={view}
            stream={stream}
            audioNote={audioNote}
            fullscreenControl={fullscreenControl}
          />
          {control.inputEnabled ? (
            <KeyTools
              onKey={onKey}
              onClipboardShortcut={onClipboardShortcut}
              systemKeys={systemKeys}
              onSystemKey={onSystemKey}
              blockInput={blockInput}
              onNotify={onNotify}
            />
          ) : null}
          <TouchTools control={control} touch={touch} />
        </>
      )}
    </RemoteToolsSheet>
  );
}

function ClipboardTools({
  control: { agentId, inputEnabled, leaseToken },
  supported,
}: Pick<StreamToolsProps, "control"> & { supported: boolean }) {
  return (
    <div className="remote-tool-group-content">
      {inputEnabled && leaseToken ? (
        <RemoteClipboardPanel
          key={`${agentId}:${leaseToken}`}
          agentId={agentId}
          controlToken={leaseToken}
          supported={supported}
        />
      ) : (
        <p role="status">Take control to use the clipboard.</p>
      )}
    </div>
  );
}

function ViewTools({
  view,
  stream,
  audioNote,
  fullscreenControl,
}: Pick<StreamToolsProps, "view" | "stream" | "audioNote" | "fullscreenControl">) {
  return (
    <RemoteToolGroup title="View">
      <div className="remote-tool-fields">
        <label>
          Quality{" "}
          <select
            className={SELECT_CLASS}
            aria-label="Stream quality"
            disabled={stream.disabled}
            value={stream.preset}
            onChange={(event) => stream.onPreset(event.target.value as StreamPreset)}
          >
            {STREAM_PRESET_OPTIONS.map((option) => (
              <option key={option.value} value={option.value} title={option.description}>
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
                    monitor.index ?? `${monitor.name}:${monitor.x}:${monitor.y}:${monitor.primary}`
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
      <div className="remote-tool-row">
        Zoom
        <span className="flex items-center gap-1">
          <Button
            variant="ghost"
            size="icon"
            type="button"
            aria-label="Zoom out"
            disabled={!view.enabled || view.zoom <= 1}
            onClick={view.onZoomOut}
          >
            <Minus aria-hidden="true" />
          </Button>
          <Button
            variant="ghost"
            type="button"
            className="min-w-14 tabular-nums"
            title="Fit the whole screen"
            aria-label={`Zoom ${view.zoom} times: fit the whole screen`}
            onClick={view.onFit}
          >
            {Math.round(view.zoom * 100)}%
          </Button>
          <Button
            variant="ghost"
            size="icon"
            type="button"
            aria-label="Zoom in"
            disabled={!view.enabled || view.zoom >= 4}
            onClick={view.onZoomIn}
          >
            <Plus aria-hidden="true" />
          </Button>
        </span>
      </div>
      <label className="remote-tool-row">
        Fullscreen takes control
        <Switch
          checked={fullscreenControl.enabled}
          onCheckedChange={(next) => fullscreenControl.onChange(next)}
        />
      </label>
      {audioNote && <p className="remote-tool-hint">{audioNote}</p>}
    </RemoteToolGroup>
  );
}

function KeyTools({
  onKey,
  onClipboardShortcut,
  systemKeys,
  onSystemKey,
  blockInput,
  onNotify,
}: Pick<
  StreamToolsProps,
  "onKey" | "onClipboardShortcut" | "systemKeys" | "onSystemKey" | "blockInput" | "onNotify"
>) {
  return (
    <RemoteToolGroup title="Send to the device">
      {systemKeys ? (
        <div className="remote-tool-buttons">
          {systemKeys === "windows" ? (
            <>
              <Button variant="outline" type="button" onClick={() => onSystemKey("ctrl-alt-del")}>
                Ctrl+Alt+Del
              </Button>
              <Button
                variant="outline"
                type="button"
                title="Presses Ctrl+Shift+Esc on the device"
                onClick={() => onSystemKey("task-manager")}
              >
                Task Manager
              </Button>
            </>
          ) : null}
          <Button variant="outline" type="button" onClick={() => onSystemKey("windows")}>
            {systemKeys === "windows" ? "Windows key" : "Super key"}
          </Button>
          <Button variant="outline" type="button" onClick={() => onSystemKey("alt-tab")}>
            Alt+Tab
          </Button>
        </div>
      ) : null}
      <div className="remote-shortcuts">
        {REMOTE_KEYS.map(([label, key]) => (
          <Button
            variant="outline"
            key={key}
            type="button"
            aria-label={`Remote ${key}`}
            onClick={() => onKey(key)}
          >
            {label}
          </Button>
        ))}
      </div>
      <div className="remote-tool-buttons">
        <Button
          variant="outline"
          type="button"
          title="Presses Ctrl+C on the device"
          onClick={() => onClipboardShortcut("c")}
        >
          Copy
        </Button>
        <Button
          variant="outline"
          type="button"
          title="Presses Ctrl+V on the device"
          onClick={() => onClipboardShortcut("v")}
        >
          Paste
        </Button>
        {onNotify ? (
          <Button variant="outline" type="button" onClick={onNotify}>
            Notification…
          </Button>
        ) : null}
      </div>
      {blockInput ? (
        <label className="remote-tool-row">
          Block the device’s mouse and keyboard
          <Switch
            checked={blockInput.enabled}
            onCheckedChange={(next) => blockInput.onChange(next)}
          />
        </label>
      ) : null}
    </RemoteToolGroup>
  );
}

function TouchTools({
  control: { inputEnabled, pointerEnabled },
  touch,
}: Pick<StreamToolsProps, "control" | "touch">) {
  return (
    <RemoteToolGroup title="Touch">
      <div className="remote-tool-fields">
        <label>
          Mode{" "}
          <select
            className={SELECT_CLASS}
            aria-label="Touch mode"
            value={touch.mode}
            onChange={(event) => touch.onMode(event.target.value as TouchMode)}
          >
            <option value="direct">Direct</option>
            <option value="trackpad">Trackpad</option>
          </select>
        </label>
        <label>
          Action{" "}
          <select
            className={SELECT_CLASS}
            aria-label="Touch action"
            value={touch.action}
            onChange={(event) => touch.onAction(event.target.value as TouchAction)}
          >
            <option value="tap" disabled={!pointerEnabled}>
              Tap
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
            <option value="pan">Move the view</option>
          </select>
        </label>
      </div>
    </RemoteToolGroup>
  );
}
