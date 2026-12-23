import { expect, test } from "bun:test";
import {
  isPart,
  programOf,
  softwareTitle,
  toSoftwareItems,
} from "../../frontend/src/features/agent-detail/lib/softwareList";

const row = (name: string, version: string | null = null, install_date: string | null = null) => ({
  name,
  version,
  publisher: null,
  install_location: null,
  install_date,
  captured_at: "2026-12-23T00:00:00Z",
});

test("titles lose what the installer added, not what names the product", () => {
  for (const [name, title] of [
    ["7-Zip 24.09 (x64)", "7-Zip"],
    ["LocalSend version 1.17.0", "LocalSend"],
    ["PDFgear 2.1.12", "PDFgear"],
    ["Python 3.10.0 (64-bit)", "Python"],
    ["Mozilla Firefox (x64 en-US)", "Mozilla Firefox"],
    ["Syncthing (Current user)", "Syncthing"],
    ["Epson Scan 2", "Epson Scan 2"],
    ["HWiNFO® 64", "HWiNFO® 64"],
    [
      "Microsoft Office LTSC Professional Plus 2024 - en-us",
      "Microsoft Office LTSC Professional Plus 2024",
    ],
  ])
    expect(softwareTitle(name)).toBe(title);
});

test("runtimes and pieces of other programs are parts, programs are not", () => {
  for (const name of [
    "Microsoft Visual C++ 2022 X64 Minimum Runtime - 14.50.35719",
    "Microsoft Visual C++ v14 Redistributable (x64) - 14.50.35719",
    "Microsoft Edge WebView2 Runtime",
    "Office 16 Click-to-Run Licensing Component",
    "Python 3.10.0 pip Bootstrap (64-bit)",
    "Python 3.10.0 Tcl/Tk Support (64-bit)",
    "Python Launcher",
  ])
    expect(isPart(name)).toBe(true);
  for (const name of ["Python 3.10.0 (64-bit)", "Microsoft Edge", "Git", "Node.js", "RustDesk"])
    expect(isPart(name)).toBe(false);
});

test("a program registered twice is listed once, with its latest date", () => {
  const items = toSoftwareItems([
    row("RustDesk", "1.4.1", "2025-07-29"),
    row("RustDesk", "1.4.1", "2025-09-15"),
    row("RustDesk", "1.3.0", "2025-01-01"),
  ]);
  expect(items.map((item) => [item.version, item.installed])).toEqual([
    ["1.4.1", "20250915"],
    ["1.3.0", "20250101"],
  ]);
});

test("the icon asked for is one the server accepts", () => {
  expect(programOf("Microsoft Edge")).toBe("msedge.exe");
  expect(programOf("RustDesk")).toBe("rustdesk.exe");
  expect(programOf("HWiNFO® 64")).toMatch(/^[a-z0-9._ -]+$/);
});
