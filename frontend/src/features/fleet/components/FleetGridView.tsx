import { useRef, type ReactNode } from "react";
import { useStaggerIn } from "@/lib/motion";
import { FleetDeviceCard } from "./FleetDeviceCard";
import type { FleetViewProps } from "./FleetTableView";

export const FLEET_GRID_CLASS =
  "grid grid-cols-1 gap-4 md:grid-cols-2 min-[87.5rem]:grid-cols-3 min-[120rem]:grid-cols-4";

/** Denser grid for the short cards of devices that connect without an agent. */
export const FLEET_COMPACT_GRID_CLASS =
  "grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3 min-[100rem]:grid-cols-4";

/** Devices as cards that show their screens. */
export function FleetGridView({
  rows,
  favoriteIds,
  onToggleFavorite,
  selection,
  handlers,
  extra,
}: FleetViewProps & {
  /** Further device cards that share this grid, such as devices that connect without an agent. */
  extra?: ReactNode;
}) {
  const grid = useRef<HTMLDivElement>(null);
  useStaggerIn(grid);
  return (
    <div ref={grid} className={FLEET_GRID_CLASS}>
      {rows.map((row) => (
        <FleetDeviceCard
          key={row.id}
          row={row}
          handlers={handlers}
          favorite={favoriteIds.has(row.id)}
          onToggleFavorite={onToggleFavorite}
          selection={
            selection && {
              checked: selection.selected.has(row.id),
              any: selection.selected.size > 0,
              disabled: selection.disabled,
              toggle: selection.toggle,
            }
          }
        />
      ))}
      {extra}
    </div>
  );
}
