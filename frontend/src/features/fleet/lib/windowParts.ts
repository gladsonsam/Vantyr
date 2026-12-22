import type { FleetRow } from "@/features/fleet/types";
import { prettyAppLabel } from "@/lib/appNames";

/** Splits "Title - App" window captions into an app line and a title line. */
export function windowParts(row: Pick<FleetRow, "lastWindow" | "liveStatus">) {
  let app = prettyAppLabel({ exeName: row.liveStatus?.app });
  let title = row.lastWindow || "-";
  if (row.lastWindow && row.lastWindow.includes(" - ")) {
    const parts = row.lastWindow.split(" - ");
    const appPart = parts[parts.length - 1].trim();
    const titlePart = parts.slice(0, -1).join(" - ").trim();
    if (appPart && titlePart) {
      app = appPart;
      title = titlePart;
    }
  }
  return { app, title };
}
