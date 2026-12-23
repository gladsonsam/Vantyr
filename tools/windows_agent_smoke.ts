// End-to-end check of remote access on a real Windows desktop: installs the built agent as its
// service, plays the server, and drives the screen, keyboard, mouse, clipboard, sound, lock screen
// and Ctrl+Alt+Del. Only for throwaway machines (a CI runner): it changes the password of the
// signed-in user and locks the session.
//
//   bun tools/windows_agent_smoke.ts <agent.exe> <output folder>
//
// Admin prompts share the desktop of the lock screen, but runners have them switched off.
//
// Needs an elevated prompt and `cert.pem` / `key.pem` for localhost, trusted by the machine, in the
// output folder. Pictures of every stage and the agent's logs are left there.

import { randomBytes, randomUUID } from "node:crypto";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { deflateSync } from "node:zlib";

const [exe, out] = Bun.argv.slice(2);
if (process.platform !== "win32" || !process.env.CI || !exe || !out)
  throw new Error("Run this on a throwaway Windows CI machine: <agent.exe> <output folder>");

type Json = Record<string, unknown>;
type Result = { name: string; outcome: "ok" | "FAILED" | "skipped"; detail?: string };
const results: Result[] = [];
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
class Skip extends Error {}

async function until<T>(what: string, look: () => T | null | undefined | false, ms = 15_000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const found = look();
    if (found) return found;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${what}`);
}
function run(...cmd: string[]) {
  const done = Bun.spawnSync(cmd, { stdout: "pipe", stderr: "pipe", timeout: 30_000 });
  return { ok: done.exitCode === 0, text: `${done.stdout}${done.stderr}`.trim() };
}
const powershell = (script: string) => run("powershell", "-NoProfile", "-Command", script);

// ── The server ───────────────────────────────────────────────────────────────
let agent: Bun.ServerWebSocket<unknown> | null = null;
let picture: { jpeg: Buffer; at: number } | null = null;
let capture: Json | null = null;
let video = 0;
let loudest = -1;
let connections = 0;
/** The longest wait for a picture since this was last set to 0. */
let gap = 0;
const recalled: { header: Json; jpeg: Buffer }[] = [];
const messages: Json[] = [];
/** A quality the agent would not pick itself, which shows that these arrived. */
const recallSettings = { jpeg_quality: 44 };
Bun.serve({
  port: 9443,
  tls: { cert: Bun.file(join(out, "cert.pem")), key: Bun.file(join(out, "key.pem")) },
  fetch: (request, server) =>
    server.upgrade(request) ? undefined : new Response("agent only", { status: 400 }),
  websocket: {
    maxPayloadLength: 64 * 1024 * 1024,
    // Like the server, ask again for the picture when the agent comes back.
    open: (socket) => {
      agent = socket;
      // Only once: the service has to keep it for the user's part of the agent, which
      // starts later.
      if (++connections === 1) send({ type: "set_recall_settings", settings: recallSettings });
      if (capture) send(capture);
    },
    close: (socket) => void (agent === socket && (agent = null)),
    message: (_, data) => {
      if (typeof data === "string") {
        messages.push(JSON.parse(data));
        return;
      }
      const magic = data.subarray(0, 4).toString("latin1");
      if (magic === "H264") video += 1;
      else if (magic === "AUD\0") {
        loudest = Math.max(loudest, 0);
        for (let at = 10; at + 4 <= data.length; at += 4)
          loudest = Math.max(loudest, Math.abs(data.readFloatLE(at)));
      } else if (magic === "HST\0") {
        const end = 8 + data.readUInt32LE(4);
        const header = JSON.parse(data.subarray(8, end).toString()) as Json;
        recalled.push({ header, jpeg: Buffer.from(data.subarray(end)) });
        send({ type: "history_frame_ack", uid: header.uid });
      } else if (data[0] === 0xff && data[1] === 0xd8) {
        const at = Date.now();
        if (picture) gap = Math.max(gap, at - picture.at);
        picture = { jpeg: Buffer.from(data), at };
      }
    },
  },
});
const send = (...commands: Json[]) => commands.forEach((c) => agent?.send(JSON.stringify(c)));
const show = (options: Json) => send((capture = { type: "start_capture", ...options }));
const answer = async (type: string, match: Json, ms?: number) =>
  until(
    type,
    () =>
      messages.find((m) => m.type === type && Object.entries(match).every(([k, v]) => m[k] === v)),
    ms,
  );
/** A picture taken from now on, kept as `<name>.jpg`. */
async function look(name: string, settle = 700) {
  await sleep(settle);
  const since = Date.now();
  const { jpeg } = (await until(
    `a picture (${name})`,
    () => picture && picture.at > since && picture,
  ))!;
  writeFileSync(join(out, `${name}.jpg`), jpeg);
  return jpeg;
}

// ── Input ────────────────────────────────────────────────────────────────────
const down = (code: string, char?: string) => ({
  type: "KeyDown",
  code,
  ...(char ? { char } : {}),
});
const up = (code: string) => ({ type: "KeyUp", code });
const tap = (code: string, char?: string) => send(down(code, char), up(code));
const chord = (...codes: string[]) =>
  send(...codes.map((c) => down(c)), ...codes.reverse().map(up));
async function clipboard(request: Json, ms?: number) {
  const request_id = randomUUID();
  send({ ...request, request_id });
  return answer("clipboard_result", { request_id }, ms);
}

/** A window with a text box that saves what is in it. */
const saved = join(out, "typed.txt");
const windowScript = join(out, "window.ps1");
writeFileSync(
  windowScript,
  `Add-Type -AssemblyName System.Windows.Forms
$f = New-Object Windows.Forms.Form -Property @{ Text='Vantyr'; TopMost=$true; StartPosition='Manual'; Left=80; Top=80; Width=500; Height=300 }
$t = New-Object Windows.Forms.TextBox -Property @{ Multiline=$true; Dock='Fill'; ShortcutsEnabled=$true }
$t.Add_KeyDown({ if ($_.Control -and $_.KeyCode -eq 'A') { $t.SelectAll(); $_.SuppressKeyPress = $true } })
$t.Add_TextChanged({ [IO.File]::WriteAllText('${saved}', $t.Text) })
$f.Controls.Add($t)
[Windows.Forms.Application]::Run($f)`,
);
const typed = () => (existsSync(saved) ? readFileSync(saved, "utf8") : "");
async function expectTyped(expected: string) {
  await until(`"${expected}"`, () => typed() === expected, 5000).catch(() => {
    throw new Error(`the window has ${JSON.stringify(typed())}, not ${JSON.stringify(expected)}`);
  });
}
async function clear() {
  const at = { x: 300, y: 250, button: "left" };
  send({ type: "MouseMove", ...at }, { type: "MouseDown", ...at }, { type: "MouseUp", ...at });
  chord("ControlLeft", "KeyA");
  tap("Delete");
  await expectTyped("");
}

async function check(name: string, test: () => Promise<string | void>) {
  try {
    results.push({ name, outcome: "ok", detail: (await test()) || undefined });
  } catch (error) {
    const outcome = error instanceof Skip ? "skipped" : "FAILED";
    results.push({ name, outcome, detail: (error as Error).message });
  }
  const last = results.at(-1)!;
  console.log(`${last.outcome.padEnd(8)}${name}${last.detail ? `: ${last.detail}` : ""}`);
}

// ── Set up ───────────────────────────────────────────────────────────────────
console.log(run("query", "session").text);
const password = `Vt-${randomBytes(9).toString("hex")}!`;
run("net", "user", process.env.USERNAME!, password);
const config = join(out, "agent.json");
writeFileSync(
  config,
  JSON.stringify({
    server_url: "wss://localhost:9443/ws/agent",
    agent_name: "smoke",
    agent_token: randomBytes(24).toString("hex"),
  }),
);
console.log(run(exe, "--import-machine-config", config).text);
for (const module of [
  "live_screen",
  "live_audio",
  "remote_input",
  "clipboard",
  "files",
  "system_info",
  "recall",
  "window_activity",
])
  if (!run(exe, "--module-permission", module, "on").ok) console.log(`could not allow ${module}`);
console.log(
  run(
    "sc.exe",
    "create",
    "VantyrAgentService",
    "binPath=",
    `"${exe}" --service`,
    "start=",
    "demand",
  ).text,
);
console.log(run("sc.exe", "start", "VantyrAgentService").text);

const processes = (argument: string) =>
  powershell(
    `(Get-CimInstance Win32_Process | Where-Object { $_.Name -ne 'powershell.exe' -and $_.CommandLine -like '*${argument}*' }).ProcessId`,
  )
    .text.split(/\s+/)
    .filter(Boolean);
const workers = () => processes("--capture-worker");

// ── The checks ───────────────────────────────────────────────────────────────
await check("the service connects", async () => {
  await until("the agent", () => agent, 60_000);
});
await check("the desktop is shown", async () => {
  show({ jpeg_quality: 70, interval_ms: 100 });
  await until("the first picture", () => picture, 30_000);
  await look("1-desktop");
});
Bun.spawn(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", windowScript]);
await check("the mouse clicks into a window", async () => {
  await sleep(6000);
  await look("2-window");
  const at = { x: 300, y: 250, button: "left" };
  send({ type: "MouseMove", ...at }, { type: "MouseDown", ...at }, { type: "MouseUp", ...at });
  await sleep(300);
  tap("KeyH", "h");
  await expectTyped("h");
});
await check("keys print what the viewer's keyboard says", async () => {
  await clear();
  // A German keyboard: Z and Y the other way round, é from a key that has none here.
  tap("KeyZ", "y");
  tap("KeyY", "z");
  tap("KeyE", "é");
  send(down("ShiftLeft"), down("Digit1", "!"), up("Digit1"), up("ShiftLeft"));
  send({ type: "TypeText", text: "Grüße €5" });
  await expectTyped("yzé!Grüße €5");
});
await check("Caps Lock on the device does not change the letters", async () => {
  await clear();
  tap("CapsLock");
  await sleep(200);
  tap("KeyA", "a");
  send({ type: "TypeText", text: "bC" });
  await sleep(200);
  tap("CapsLock");
  await expectTyped("abC");
});
await check("copying on the device is noticed at once", async () => {
  await clear();
  send({ type: "TypeText", text: "copy me" });
  await expectTyped("copy me");
  const { revision } = await clipboard({ type: "ClipboardRead", watch: true });
  const change = clipboard({ type: "ClipboardRead", watch: true, after: revision }, 10_000);
  chord("ControlLeft", "KeyA");
  chord("ControlLeft", "KeyC");
  const reply = await change;
  if (reply.text !== "copy me") throw new Error(JSON.stringify(reply));
});
await check("text sent to the clipboard is pasted", async () => {
  await clear();
  const reply = await clipboard({ type: "ClipboardWrite", text: "päste\r\nme" });
  if (!reply.ok) throw new Error(JSON.stringify(reply));
  chord("ControlLeft", "KeyV");
  await expectTyped("päste\r\nme");
});
await check("pictures go to the clipboard and back", async () => {
  const sent = await clipboard({ type: "ClipboardWrite", png: tinyPng() });
  if (!sent.ok) throw new Error(JSON.stringify(sent));
  const { png } = await clipboard({ type: "ClipboardRead" });
  if (typeof png !== "string") throw new Error("no picture came back");
  const size = Buffer.from(png, "base64").subarray(16, 24);
  if (size.readUInt32BE(0) !== 3 || size.readUInt32BE(4) !== 2) throw new Error("another picture");
});
await check("a file lands on the desktop", async () => {
  const name = `${randomUUID()}.txt`;
  const path = `__desktop__/${name}`;
  const data = Buffer.from("hello").toString("base64");
  send({ type: "WriteFileChunk", path, chunk_index: 0, total_chunks: 1, data });
  const reply = await answer("file_upload_result", { path });
  if (!reply.ok) throw new Error(JSON.stringify(reply));
  const file =
    powershell(`[Environment]::GetFolderPath('Desktop')`).text || join(homedir(), "Desktop");
  if (readFileSync(join(file, name), "utf8") !== "hello") throw new Error("the file differs");
});
await check("a large file comes back whole", async () => {
  const data = randomBytes(5 * 1024 * 1024 + 123);
  const path = join(out, "download.bin");
  writeFileSync(path, data);
  send({ type: "ReadFile", path });
  const chunks = () => messages.filter((m) => m.type === "file_chunk" && m.path === path);
  await until("the last piece", () => {
    const [first] = chunks();
    return first && chunks().length === first.total_chunks;
  });
  rmSync(path);
  const parts = chunks().map((m) => Buffer.from(m.data as string, "base64"));
  if (!Buffer.concat(parts).equals(data)) throw new Error("the file differs");
});
await check("settings sent before the user's part started still reach it", async () => {
  const log = join(process.env.ProgramData!, "Vantyr", "user-agent.log");
  await until("them in its log", () => readFileSync(log, "utf8").includes("q=44)."));
});
await check("Recall keeps pictures with their words", async () => {
  const words = ({ header }: { header: Json }) => (header.ocr_words as Json[] | null)?.length ?? 0;
  await until("a picture", () => recalled.length > 0, 30_000);
  if (recalled.some(({ jpeg }) => jpeg[0] !== 0xff || jpeg[1] !== 0xd8))
    throw new Error("not a picture");
  if (new Set(recalled.map(({ header }) => header.uid)).size < recalled.length)
    throw new Error("one was sent twice");
  writeFileSync(join(out, "recall.jpg"), recalled.at(-1)!.jpeg);
  return `${recalled.length} with ${recalled.map(words).join(", ")} words`;
});
await check("blocking the local input leaves the remote one working", async () => {
  await clear();
  send({ type: "BlockInput", enabled: true });
  tap("KeyB", "b");
  await expectTyped("b");
  send({ type: "BlockInput", enabled: false });
});
await check("the sound is heard", async () => {
  const devices = powershell(`(Get-CimInstance Win32_SoundDevice).Name`).text;
  if (!devices) throw new Skip("this machine has no sound device");
  send({ type: "start_audio" });
  await until("the sound stream", () => loudest >= 0, 15_000);
  const player = powershell(
    `(New-Object Media.SoundPlayer 'C:\\Windows\\Media\\Alarm01.wav').PlaySync()`,
  );
  await sleep(500);
  send({ type: "stop_audio" });
  if (loudest < 0.01) throw new Error(`nothing heard on ${devices}; ${player.text}`);
  return `loudest sample ${loudest.toFixed(2)} from ${devices}`;
});
await check("the worker is replaced when it ends, and the picture comes back", async () => {
  const [before] = workers();
  run("taskkill", "/F", "/PID", before);
  await sleep(500);
  picture = null;
  await until("a new picture", () => picture, 20_000);
  return `${before} → ${workers()[0]}`;
});
await check("the user's part starting anew, as at a sign-in, goes unnoticed", async () => {
  const [before] = processes("--service-managed");
  if (!before) throw new Error("it does not run");
  await look("2-before-restart");
  const connected = connections;
  gap = 0;
  run("taskkill", "/F", "/PID", before);
  const end = Date.now() + 20_000;
  let after: string | undefined;
  while (!after && Date.now() < end) {
    await sleep(500);
    after = processes("--service-managed").find((id) => id !== before);
  }
  if (!after) throw new Error("it did not come back");
  // It says what it is set to once it is up, which must not make the service reconnect.
  await look("2-after-restart", 5000);
  if (connections !== connected) throw new Error("the agent reconnected to the server");
  if (gap > 2500) throw new Error(`no picture for ${gap} ms`);
  return `${before} → ${after}, longest wait for a picture ${gap} ms`;
});
await check("H.264 video plays", async () => {
  show({ codec: "h264", delta_frames: true, interval_ms: 50 });
  await until("video", () => video > 2, 15_000);
  show({ jpeg_quality: 70, interval_ms: 100 });
});
await check("Ctrl+Alt+Del opens the security screen, Escape closes it", async () => {
  const before = await look("3-before-sas", 2000);
  send({ type: "CtrlAltDel" });
  const during = await look("4-security-screen", 3000);
  if (similar(before, during)) throw new Error("the picture did not change");
  tap("Escape");
  await sleep(2000);
  await clear();
  tap("KeyK", "k");
  await expectTyped("k");
});
await check(
  "the locked screen is shown, refuses the clipboard and takes the password",
  async () => {
    await clear();
    const before = await look("5-before-lock");
    gap = 0;
    run("rundll32.exe", "user32.dll,LockWorkStation");
    const locked = await look("6-locked", 4000);
    if (similar(before, locked)) throw new Skip("this machine cannot be locked");
    const reply = await clipboard({ type: "ClipboardWrite", text: "no" });
    if (reply.ok) throw new Error("the clipboard took text while locked");
    // Servers ask for Ctrl+Alt+Del first, other editions for any key.
    send({ type: "CtrlAltDel" });
    tap("Space");
    await look("7-sign-in", 4000);
    send({ type: "TypeText", text: password });
    await look("8-password");
    tap("Enter");
    await look("9-unlocked", 5000);
    tap("KeyU", "u");
    await expectTyped("u");
    return `longest wait for a picture ${gap} ms`;
  },
);
await check("the agent stayed connected to the server all along", async () => {
  if (connections !== 1) throw new Error(`it connected ${connections} times`);
});

// ── Afterwards ───────────────────────────────────────────────────────────────
run("sc.exe", "stop", "VantyrAgentService");
await sleep(2000);
const info = messages.find((m) => m.type === "agent_info");
console.log("\ncapabilities:", JSON.stringify(info?.capabilities));
for (const log of ["service.log", "capture-worker.log", "user-agent.log"]) {
  const path = join(process.env.ProgramData!, "Vantyr", log);
  if (!existsSync(path)) continue;
  const text = readFileSync(path, "utf8").replaceAll(password, "***");
  writeFileSync(join(out, log), text);
  console.log(`\n── ${log}\n${text.split("\n").slice(-60).join("\n")}`);
}
for (const secret of ["key.pem", "agent.json"]) rmSync(join(out, secret), { force: true });
const failed = results.filter((r) => r.outcome === "FAILED");
console.log(`\n${results.length - failed.length} of ${results.length} fine`);
process.exit(failed.length ? 1 : 0);

/** Pictures of the same screen compress to about the same size. */
function similar(a: Buffer, b: Buffer) {
  return Math.abs(a.length - b.length) / Math.max(a.length, b.length) < 0.02;
}

/** A 3×2 picture. */
function tinyPng(): string {
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const frame = Buffer.alloc(8);
    frame.writeUInt32BE(data.length, 0);
    frame.writeUInt32BE(Bun.hash.crc32(body), 4);
    return Buffer.concat([frame.subarray(0, 4), body, frame.subarray(4)]);
  };
  const header = Buffer.from([0, 0, 0, 3, 0, 0, 0, 2, 8, 2, 0, 0, 0]);
  const rows = Buffer.concat([0, 1].map(() => Buffer.from([0, 255, 0, 0, 0, 255, 0, 0, 0, 255])));
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows)),
    chunk("IEND", Buffer.alloc(0)),
  ]).toString("base64");
}
