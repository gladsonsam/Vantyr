import type { OpenTerminal } from "@/features/remote/lib/terminalLink";

const PROMPT = "\x1b[36mPS C:\\Users\\Demo>\x1b[0m ";
const REPLY_MS = 60;

const FILES = `
    Directory: C:\\Users\\Demo

Mode                 LastWriteTime         Length Name
----                 -------------         ------ ----
d----          12/18/2026  9:12 AM                Documents
d----          12/21/2026  4:40 PM                Downloads
-a---          12/22/2026  8:03 AM            544 notes.txt
`;

const REPLIES: Record<string, string> = {
  help: "Try dir, whoami, hostname, ping, cls or exit.",
  dir: FILES,
  ls: FILES,
  whoami: "demo\\demo",
  hostname: "DESKTOP-DEMO",
  ping: "Reply from 10.0.2.1: \x1b[32mtime=2ms\x1b[0m TTL=64",
};

/** A pretend PowerShell: enough to try the terminal without a device behind it. */
export const openDemoTerminal: OpenTerminal = (_agentId, _size, handlers) => {
  const encoder = new TextEncoder();
  const timers = new Set<ReturnType<typeof setTimeout>>();
  let line = "";
  const later = (ms: number, run: () => void) => {
    const timer = setTimeout(() => {
      timers.delete(timer);
      run();
    }, ms);
    timers.add(timer);
  };
  const print = (text: string) => handlers.onOutput(encoder.encode(text.replace(/\n/g, "\r\n")));

  const run = (command: string) => {
    const name = command.trim().split(/\s+/)[0]?.toLowerCase() ?? "";
    if (name === "exit") {
      handlers.onExit();
      handlers.onClose();
    } else if (name === "cls" || name === "clear") print(`\x1b[2J\x1b[H${PROMPT}`);
    else if (!name) print(PROMPT);
    else {
      const reply = REPLIES[name] ?? `\x1b[31m${name}: not part of this demo. Type help.\x1b[0m`;
      print(`${reply}\n${PROMPT}`);
    }
  };

  later(150, handlers.onOpen);
  later(400, () =>
    print(`PowerShell 7.6 (demo)\nType \x1b[32mhelp\x1b[0m to look around.\n\n${PROMPT}`),
  );

  return {
    input: (data) => {
      if (data.startsWith("\x1b")) return;
      for (const char of data) {
        if (char === "\r") {
          const command = line;
          line = "";
          print("\n");
          later(REPLY_MS, () => run(command));
        } else if (char === "\x7f") {
          if (line) print("\b \b");
          line = line.slice(0, -1);
        } else if (char === "\x03") {
          line = "";
          print(`^C\n${PROMPT}`);
        } else if (char >= " ") {
          line += char;
          print(char);
        }
      }
    },
    resize: () => undefined,
    close: () => {
      for (const timer of timers) clearTimeout(timer);
    },
  };
};
