import type { FileItem } from "./useFolderListing";

export interface Folder {
  path: string;
  items: FileItem[];
  /** When the device sent it, on this browser's clock. */
  at: number;
}

const MAX_FOLDERS = 200;
/** Every folder seen since the page loaded, so going back to one never waits. */
const folders = new Map<string, Folder>();

const keyOf = (agentId: string, path: string) =>
  `${agentId}|${path.toLowerCase().replace(/\\+$/, "")}`;

export function cachedFolder(agentId: string, path: string): Folder | undefined {
  return folders.get(keyOf(agentId, path));
}

/** Keeps a listing; `landing` also remembers it as where the device opens when no path is asked for. */
export function rememberFolder(agentId: string, folder: Folder, landing = false) {
  const keys = landing
    ? [keyOf(agentId, folder.path), keyOf(agentId, "")]
    : [keyOf(agentId, folder.path)];
  for (const key of keys) {
    folders.delete(key);
    folders.set(key, folder);
  }
  for (const oldest of folders.keys()) {
    if (folders.size <= MAX_FOLDERS) break;
    folders.delete(oldest);
  }
}

export function isFresh(folder: Folder | undefined, withinMs: number): boolean {
  return folder !== undefined && Date.now() - folder.at < withinMs;
}
