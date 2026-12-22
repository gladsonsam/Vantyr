import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import type { TerminalSize } from "./terminalLink";

export const TERMINAL_BACKGROUND = "#0c0d10";

const THEME = {
  background: TERMINAL_BACKGROUND,
  foreground: "#e4e6eb",
  cursor: "#20dd8f",
  cursorAccent: TERMINAL_BACKGROUND,
  selectionBackground: "#20dd8f40",
  black: "#1c1e24",
  red: "#ff6b6b",
  green: "#20dd8f",
  yellow: "#ffc857",
  blue: "#5aa9ff",
  magenta: "#c792ea",
  cyan: "#4fd6e0",
  white: "#d5d8df",
  brightBlack: "#6b7180",
  brightRed: "#ff8787",
  brightGreen: "#5ff0b0",
  brightYellow: "#ffd98a",
  brightBlue: "#8cc4ff",
  brightMagenta: "#dcb3f5",
  brightCyan: "#86e8ef",
  brightWhite: "#ffffff",
};

const isMac = /Mac|iPhone|iPad/.test(navigator.platform);

/** Ctrl+C copies when text is selected and interrupts otherwise; Ctrl+V pastes (Cmd on a Mac). */
function handleClipboardKeys(term: Terminal, event: KeyboardEvent): boolean {
  if (event.type !== "keydown" || isMac || !event.ctrlKey || event.altKey) return true;
  const key = event.key.toLowerCase();
  // Left to the browser, which hands xterm a paste event.
  if (key === "v") return false;
  if (key !== "c" || !(event.shiftKey || term.hasSelection())) return true;
  event.preventDefault();
  void navigator.clipboard?.writeText(term.getSelection());
  term.clearSelection();
  return false;
}

export interface TerminalScreen {
  term: Terminal;
  size: () => TerminalSize;
  dispose: () => void;
}

/** The emulator itself: drawn on the GPU where it can be, always as large as `element`. */
export function mountTerminalScreen(element: HTMLElement): TerminalScreen {
  const term = new Terminal({
    cursorBlink: true,
    cursorStyle: "bar",
    cursorWidth: 2,
    fontFamily:
      '"Cascadia Code", "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
    fontSize: 14,
    lineHeight: 1.2,
    scrollback: 10_000,
    smoothScrollDuration: 0,
    theme: THEME,
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.loadAddon(new WebLinksAddon());
  term.attachCustomKeyEventHandler((event) => handleClipboardKeys(term, event));
  term.open(element);
  try {
    const gpu = new WebglAddon();
    // Without it (lost or unavailable), xterm goes back to drawing with the DOM.
    gpu.onContextLoss(() => gpu.dispose());
    term.loadAddon(gpu);
  } catch {
    /* no WebGL here */
  }
  fit.fit();
  const watcher = new ResizeObserver(() => fit.fit());
  watcher.observe(element);
  return {
    term,
    size: () => ({ cols: term.cols, rows: term.rows }),
    dispose: () => {
      watcher.disconnect();
      term.dispose();
    },
  };
}
