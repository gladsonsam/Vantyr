import type { AgentSoftwareRow } from "@/api/types";
import { installDateSortKey } from "@/lib/utils";

export interface SoftwareItem {
  /** What people call it, without the version, architecture or language the installer adds. */
  title: string;
  /** The name exactly as installed. */
  name: string;
  version: string;
  publisher: string;
  /** A runtime or a piece of another program: nothing anyone opens or looks for. */
  part: boolean;
  /** `YYYYMMDD`, or undefined when unknown so undated rows sort last. */
  installed: string | undefined;
}

const PARTS = [
  /\b(?:runtime|redistributable|sdk|targeting pack|language pack|hotfix|driver package)\b/i,
  /\b(?:compatibility fix database|update health tools|click-to-run)\b/i,
  // The Python installer lists each of its pieces next to "Python 3.12.4 (64-bit)".
  /^python (?:launcher|[\d.]+ [a-z])/i,
];

export function isPart(name: string): boolean {
  return PARTS.some((pattern) => pattern.test(name.trim()));
}

export function softwareTitle(name: string): string {
  const title = name
    .trim()
    // "(x64)", "(64-bit)", "(x64 en-US)", "(Current user)"
    .replace(/\s*\((?:x64|x86|arm64|64-bit|32-bit|current user|user)\b[^)]*\)/gi, "")
    .replace(/\s+-\s+[a-z]{2}-[a-z]{2}$/i, "")
    // "LocalSend version 1.17.0", "PDFgear 2.1.12"; a lone "2022" or "365" is part of the name.
    .replace(/\s+-?\s*(?:version\s+)?v?\d+(?:\.\d+)+$/i, "")
    .trim();
  return title || name.trim();
}

/** One row per program and version: some installers register the same one twice. */
export function toSoftwareItems(rows: AgentSoftwareRow[]): SoftwareItem[] {
  const items = new Map<string, SoftwareItem>();
  for (const row of rows) {
    const part = isPart(row.name);
    const item: SoftwareItem = {
      title: part ? row.name.trim() : softwareTitle(row.name),
      name: row.name,
      version: row.version ?? "",
      publisher: row.publisher ?? "",
      part,
      installed: installDateSortKey(row.install_date),
    };
    const key = `${item.name}\n${item.version}\n${item.publisher}`.toLowerCase();
    const seen = items.get(key);
    if (!seen || (item.installed ?? "") > (seen.installed ?? "")) items.set(key, item);
  }
  return [...items.values()];
}

const PROGRAMS: readonly [RegExp, string][] = [
  [/^microsoft edge$/i, "msedge.exe"],
  [/^google chrome$/i, "chrome.exe"],
  [/^mozilla firefox/i, "firefox.exe"],
  [/^copilot$/i, "copilotapp.exe"],
  [/^microsoft (?:365|office)\b/i, "officec2rclient.exe"],
  [/^microsoft onedrive$/i, "onedrive.exe"],
  [/^visual studio code$|^microsoft visual studio code$/i, "code.exe"],
  [/^pdfgear$/i, "pdflauncher.exe"],
  [/^vlc media player$/i, "vlc.exe"],
  [/^powershell\b/i, "pwsh.exe"],
];

/** The program whose icon the device most likely sent for this title; a wrong guess just has no icon. */
export function programOf(title: string): string {
  const known = PROGRAMS.find(([pattern]) => pattern.test(title));
  return known ? known[1] : `${title.toLowerCase().replace(/[^a-z0-9._ -]/g, "")}.exe`;
}
