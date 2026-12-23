// What the agent costs on a real Windows desktop: runs one or more builds of it as the service on
// the same machine, one after the other, and prints processor time, wakeups, memory and how soon a
// key press shows in the picture. Only for throwaway machines (a CI runner).
//
//   bun tools/windows_agent_load.ts <output folder> <name>=<agent.exe> [<name>=<agent.exe> …]
//
// Needs an elevated prompt and `cert.pem` / `key.pem` for localhost, trusted by the machine, in the
// output folder.

import { randomBytes } from "node:crypto";
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [out, ...builds] = Bun.argv.slice(2);
if (process.platform !== "win32" || !process.env.CI || !out || !builds.length)
  throw new Error("Run this on a throwaway Windows CI machine: <output folder> <name>=<agent.exe>");

type Json = Record<string, unknown>;
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const sum = (values: number[]) => values.reduce((a, b) => a + b, 0);
function run(...cmd: string[]) {
  const done = Bun.spawnSync(cmd, { stdout: "pipe", stderr: "pipe", timeout: 60_000 });
  return { ok: done.exitCode === 0, text: `${done.stdout}${done.stderr}`.trim() };
}
const powershell = (script: string) => run("powershell", "-NoProfile", "-Command", script).text;

let agent: Bun.ServerWebSocket<unknown> | null = null;
let frames = 0;
let bytes = 0;
let recall = 0;
let onFrame: (() => void) | null = null;
Bun.serve({
  port: 9443,
  tls: { cert: Bun.file(join(out, "cert.pem")), key: Bun.file(join(out, "key.pem")) },
  fetch: (request, server) =>
    server.upgrade(request) ? undefined : new Response("agent only", { status: 400 }),
  websocket: {
    maxPayloadLength: 64 * 1024 * 1024,
    open: (socket) => void (agent = socket),
    close: (socket) => void (agent === socket && (agent = null)),
    message: (socket, data) => {
      if (typeof data === "string") return;
      if (data.subarray(0, 4).toString("latin1") === "H264") {
        frames += 1;
        bytes += data.length;
        onFrame?.();
        return;
      }
      if (data.subarray(0, 4).toString("latin1") !== "HST\0") return;
      const { uid } = JSON.parse(data.subarray(8, 8 + data.readUInt32LE(4)).toString());
      recall += 1;
      socket.send(JSON.stringify({ type: "history_frame_ack", uid }));
    },
  },
});
const send = (...commands: Json[]) => commands.forEach((c) => agent?.send(JSON.stringify(c)));

/** Processor time (ms), context switches and private memory (MB) of all the agent's processes. */
function usage() {
  const lines = powershell(`
    $ids = @((Get-CimInstance Win32_Process | Where-Object ExecutablePath -like '*\\agent-under-test.exe').ProcessId)
    $switches = @{}
    Get-CimInstance Win32_PerfRawData_PerfProc_Thread | Where-Object { $ids -contains $_.IDProcess } |
      ForEach-Object { $switches[[int]$_.IDProcess] += [double]$_.ContextSwitchesPersec }
    foreach ($id in $ids) { $p = Get-Process -Id $id
      "$id $($p.TotalProcessorTime.TotalMilliseconds) $($switches[[int]$id]) $($p.PrivateMemorySize64 / 1MB)" }`);
  const now = Date.now();
  const processes = lines.split(/\r?\n/).map((line) => line.trim().split(" ").map(Number));
  return { now, processes: processes.filter((p) => p.length === 4 && p.every(Number.isFinite)) };
}
async function measure(ms: number) {
  const before = usage();
  const [framesBefore, bytesBefore] = [frames, bytes];
  await sleep(ms);
  const [framesAfter, bytesAfter] = [frames, bytes];
  const after = usage();
  const seconds = (after.now - before.now) / 1000;
  const grown = (column: number) =>
    sum(
      after.processes.map((p) => {
        const old = before.processes.find((b) => b[0] === p[0]);
        return p[column] - (old?.[column] ?? 0);
      }),
    );
  return {
    "CPU % of one core": +(grown(1) / seconds / 10).toFixed(2),
    "wakeups/s": Math.round(grown(2) / seconds),
    "memory MB": Math.round(sum(after.processes.map((p) => p[3]))),
    processes: after.processes.length,
    "pictures/s": +((framesAfter - framesBefore) / (ms / 1000)).toFixed(1),
    "Mbit/s": +(((bytesAfter - bytesBefore) * 8) / ms / 1000).toFixed(2),
  };
}

const windowScript = join(out, "load-window.ps1");
writeFileSync(
  windowScript,
  `param([switch]$Moving)
Add-Type -AssemblyName System.Windows.Forms
$f = New-Object Windows.Forms.Form -Property @{ Text='Load'; TopMost=$true; StartPosition='Manual'; Left=80; Top=80; Width=600; Height=400 }
$t = New-Object Windows.Forms.TextBox -Property @{ Multiline=$true; Dock='Fill' }
$f.Controls.Add($t)
if ($Moving) {
  $n = 0
  $timer = New-Object Windows.Forms.Timer -Property @{ Interval=30 }
  $timer.Add_Tick({ $script:n++; $f.Left = 80 + 5 * ($script:n % 60); $t.Text = "line $($script:n)\`r\`n" * 20 })
  $timer.Start()
}
[Windows.Forms.Application]::Run($f)`,
);
const open = (...more: string[]) =>
  Bun.spawn([
    "powershell",
    "-NoProfile",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    windowScript,
    ...more,
  ]);
/** Close a window opened with {@link open}. */
const shut = (window: Bun.Subprocess) => run("taskkill", "/F", "/T", "/PID", String(window.pid));

/** How long after a key press the picture changes, in ms: the middle and the slow end of 30. */
async function keyToPicture() {
  const at = { x: 300, y: 250, button: "left" };
  send({ type: "MouseMove", ...at }, { type: "MouseDown", ...at }, { type: "MouseUp", ...at });
  await sleep(1500);
  const times: number[] = [];
  for (let i = 0; i < 30; i++) {
    // Off the caret's own blinking rhythm.
    await sleep(700 + Math.random() * 300);
    const start = performance.now();
    const seen = new Promise<number | null>((resolve) => {
      onFrame = () => resolve(performance.now() - start);
      setTimeout(() => resolve(null), 2000);
    });
    send({ type: "KeyDown", code: "KeyA", char: "a" }, { type: "KeyUp", code: "KeyA" });
    const took = await seen;
    onFrame = null;
    if (took !== null) times.push(took);
  }
  times.sort((a, b) => a - b);
  const at_ = (part: number) => Math.round(times[Math.floor((times.length - 1) * part)] ?? NaN);
  return { seen: times.length, "middle ms": at_(0.5), "slow end ms": at_(0.9) };
}

const config = join(out, "load-agent.json");
const settings = { server_url: "wss://localhost:9443/ws/agent", agent_name: "load" };
writeFileSync(
  config,
  JSON.stringify({ ...settings, agent_token: randomBytes(24).toString("hex") }),
);
const exe = join(out, "agent-under-test.exe");
const results: Json = {};

for (const build of builds) {
  const [name, path] = [build.slice(0, build.indexOf("=")), build.slice(build.indexOf("=") + 1)];
  const copied = powershell(`Copy-Item -Force '${path}' '${exe}'`);
  if (copied) throw new Error(copied);
  run(exe, "--import-machine-config", config);
  const modules =
    "keyboard_text idle_activity window_activity browser_urls recall live_screen live_audio remote_input clipboard files software_inventory resource_metrics system_info app_policy network_policy logs";
  for (const module of modules.split(" "))
    if (!run(exe, "--module-permission", module, "on").ok) console.log(`could not allow ${module}`);
  run(
    "sc.exe",
    "create",
    "VantyrAgentService",
    "binPath=",
    `"${exe}" --service`,
    "start=",
    "demand",
  );
  run("sc.exe", "start", "VantyrAgentService");
  for (let waited = 0; !agent; waited += 200) {
    if (waited > 60_000) throw new Error(`${name} did not connect`);
    await sleep(200);
  }
  const result: Json = {};
  const step = async (what: string, test: () => Promise<Json>) => {
    result[what] = await test();
    console.log(`${name}, ${what}: ${JSON.stringify(result[what])}`);
  };
  // First reports and the software list (after a minute) are over by then.
  await sleep(90_000);
  await step("in the background", () => measure(60_000));

  send({ type: "start_capture", codec: "h264", delta_frames: true, interval_ms: 33 });
  const still = open();
  await sleep(8000);
  await step("watched, still screen", () => measure(20_000));
  await step("key press to picture", keyToPicture);
  shut(still);
  const moving = open("-Moving");
  await sleep(8000);
  await step("watched, moving window", () => measure(20_000));
  shut(moving);
  send({ type: "stop_capture" });
  await sleep(10_000);
  await step("after watching", () => measure(30_000));
  result["Recall pictures"] = recall;
  console.log(`${name}, Recall pictures: ${recall}`);
  recall = 0;
  results[name] = result;

  run("sc.exe", "stop", "VantyrAgentService");
  await sleep(4000);
  run("taskkill", "/F", "/IM", "agent-under-test.exe");
  run("sc.exe", "delete", "VantyrAgentService");
  await sleep(3000);
  agent = null;
}
writeFileSync(join(out, "load.json"), JSON.stringify(results, null, 2));
for (const file of [config, exe]) rmSync(file, { force: true });
process.exit(0);
