import type { SavedFleetView } from "./fleetPreferences";
import { DEFAULT_FLEET_SORT } from "./fleetSort";

/** Up to this many devices are all on screen at once, so arranging them only adds buttons. */
const FEW_DEVICES = 8;

/** Which list controls earn their place. One that is in use always stays, so it can be undone. */
export function toolbarControls(
  current: Omit<SavedFleetView, "name">,
  counts: { all: number; active: number; afk: number; offline: number },
) {
  const many = counts.all > FEW_DEVICES;
  const statuses = [counts.active, counts.afk, counts.offline].filter((count) => count > 0).length;
  const sorted =
    current.sort.key !== DEFAULT_FLEET_SORT.key ||
    current.sort.direction !== DEFAULT_FLEET_SORT.direction;
  return {
    status: statuses > 1 || current.status !== "all",
    favorites: many || current.favoritesOnly,
    sort: many || sorted,
    view: many || current.view === "table",
    save: many,
  };
}
