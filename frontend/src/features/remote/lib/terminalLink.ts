import { buildWsUrl } from "@/api/serverSettings";

export interface TerminalSize {
  cols: number;
  rows: number;
}

export interface TerminalHandlers {
  onOpen: () => void;
  onOutput: (bytes: Uint8Array) => void;
  /** The shell ended by itself (`exit`). */
  onExit: () => void;
  onError: (message: string) => void;
  onClose: () => void;
}

/** One shell on one device, for as long as it is open. */
export interface TerminalLink {
  input: (data: string) => void;
  resize: (size: TerminalSize) => void;
  close: () => void;
}

export type OpenTerminal = (
  agentId: string,
  size: TerminalSize,
  handlers: TerminalHandlers,
) => TerminalLink;

function bytesFromBase64(text: string): Uint8Array {
  return Uint8Array.from(atob(text), (char) => char.charCodeAt(0));
}

/** `/ws/terminal`: the server starts a shell on the device and relays it. */
export const openTerminalSocket: OpenTerminal = (agentId, size, handlers) => {
  const query = new URLSearchParams({
    agent_id: agentId,
    cols: String(size.cols),
    rows: String(size.rows),
  });
  const socket = new WebSocket(`${buildWsUrl("/ws/terminal")}?${query}`);
  const send = (message: object) => {
    if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
  };
  socket.onopen = handlers.onOpen;
  socket.onclose = handlers.onClose;
  socket.onmessage = (event: MessageEvent<string>) => {
    let message: { type?: string; data_b64?: string; message?: string };
    try {
      message = JSON.parse(event.data);
    } catch {
      return;
    }
    if (message.type === "terminal_output" && message.data_b64)
      handlers.onOutput(bytesFromBase64(message.data_b64));
    else if (message.type === "terminal_exit") handlers.onExit();
    else if (message.type === "terminal_error")
      handlers.onError(message.message ?? "The terminal failed");
  };
  return {
    input: (data) => send({ type: "input", data }),
    resize: (next) => send({ type: "resize", ...next }),
    close: () => {
      socket.onopen = socket.onclose = socket.onmessage = null;
      socket.close();
    },
  };
};
