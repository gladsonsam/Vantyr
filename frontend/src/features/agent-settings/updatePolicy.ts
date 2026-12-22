import { isNewerVersion, normalizeVersion } from "@/features/fleet/lib/fleetUtils";

export type AutoUpdateChoice = "inherit" | "on" | "off";

export type VersionState = "installed-unknown" | "latest-unknown" | "available" | "current";

/** Installed version against the latest the server knows of. Unknown on either side is never "up to date". */
export function versionState(installed: string | null, latest: string | null): VersionState {
  if (!normalizeVersion(installed)) return "installed-unknown";
  if (!normalizeVersion(latest)) return "latest-unknown";
  return isNewerVersion(latest, installed) ? "available" : "current";
}

export function versionLabel(version: string | null): string {
  const clean = normalizeVersion(version);
  return clean ? `v${clean}` : "Unknown";
}

export function autoUpdateChoice(override: { enabled: boolean } | null): AutoUpdateChoice {
  return override === null ? "inherit" : override.enabled ? "on" : "off";
}
