import type { ReactNode } from "react";
import { useEffect, useRef, useState } from "react";
import {
  ArrowDownUp,
  Bookmark,
  BookmarkPlus,
  Eye,
  LayoutGrid,
  List,
  Search,
  Star,
  Trash2,
  X,
} from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import {
  Field,
  FieldDescription,
  FieldLabel,
} from "@vantyr/ui/components/field";
import { Input } from "@vantyr/ui/components/input";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@vantyr/ui/components/input-group";
import { Tabs, TabsList, TabsTrigger } from "@vantyr/ui/components/tabs";
import { Toggle } from "@vantyr/ui/components/toggle";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import type {
  FleetPreferences,
  FleetStatusFilter,
  SavedFleetView,
} from "@/features/fleet/lib/fleetPreferences";
import {
  DEFAULT_FLEET_SORT,
  type FleetSort,
} from "@/features/fleet/lib/fleetSort";

const SORT_LABELS: Record<FleetSort["key"], string> = {
  connectivity: "Connectivity",
  name: "Name",
  last_seen: "Last seen",
  first_seen: "Date added",
  agent_version: "Agent version",
};

function directionLabel(
  key: FleetSort["key"],
  direction: FleetSort["direction"],
) {
  if (key === "connectivity")
    return direction === "asc" ? "Online first" : "Offline first";
  if (key === "last_seen" || key === "first_seen")
    return direction === "asc" ? "Oldest first" : "Newest first";
  if (key === "agent_version")
    return direction === "asc" ? "Lowest first" : "Highest first";
  return direction === "asc" ? "A–Z" : "Z–A";
}

export type StatusCounts = Record<FleetStatusFilter, number>;

interface Props {
  extraActions?: ReactNode;
  current: Omit<SavedFleetView, "name">;
  counts: StatusCounts;
  preferences: FleetPreferences;
  ready: boolean;
  onSearch: (value: string) => void;
  onStatus: (value: FleetStatusFilter) => void;
  onView: (value: "grid" | "table") => void;
  onSort: (value: FleetSort) => void;
  onFavoritesOnly: (value: boolean) => void;
  onApply: (view: SavedFleetView) => void;
  onSave: (name: string) => void;
  onRemove: (name: string) => void;
  onClear: () => void;
  /** Optional list columns for the View menu (list layout only). */
  columns?: { id: string; label: string; visible: boolean }[];
  onToggleColumn?: (id: string) => void;
}

// "Online" is Active + Away, so it stays a saved-view filter without a tab of its own.
const STATUS_TABS: { value: FleetStatusFilter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "active", label: "Active" },
  { value: "afk", label: "Away" },
  { value: "offline", label: "Offline" },
];

export function FleetToolbar({
  extraActions,
  current,
  counts,
  preferences,
  ready,
  onSearch,
  onStatus,
  onView,
  onSort,
  onFavoritesOnly,
  onApply,
  onSave,
  onRemove,
  onClear,
  columns = [],
  onToggleColumn,
}: Props) {
  const [saveOpen, setSaveOpen] = useState(false);
  const [name, setName] = useState("");
  const tabsScroller = useRef<HTMLDivElement>(null);
  const filtered = Boolean(
    current.search.trim() || current.status !== "all" || current.favoritesOnly,
  );
  const trimmed = name.trim();
  const full =
    preferences.views.length >= 20 &&
    !preferences.views.some((view) => view.name === trimmed);
  const canSave =
    ready && Boolean(trimmed) && !full && current.search.length <= 512;

  useEffect(() => {
    tabsScroller.current
      ?.querySelector<HTMLElement>("[data-active]")
      ?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [current.status]);

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-end gap-4 border-b border-border/60">
        <div
          ref={tabsScroller}
          className="-mb-px min-w-0 flex-1 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        >
          <Tabs
            value={current.status}
            onValueChange={(value) => onStatus(value as FleetStatusFilter)}
          >
            <TabsList
              variant="line"
              aria-label="Device status"
              className="h-11! w-max gap-2 p-0"
            >
              {STATUS_TABS.map((tab) => (
                <TabsTrigger
                  key={tab.value}
                  value={tab.value}
                  className="h-full! flex-none gap-2 px-2.5 after:bottom-0!"
                >
                  {tab.label}
                  <span className="text-xs text-muted-foreground tabular-nums">
                    {counts[tab.value]}
                  </span>
                </TabsTrigger>
              ))}
            </TabsList>
          </Tabs>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <InputGroup className="h-9 min-w-0 flex-1 basis-40 rounded-lg border-border/80 bg-card/55 sm:max-w-64 sm:flex-none sm:basis-64">
          <InputGroupAddon>
            <Search />
          </InputGroupAddon>
          <InputGroupInput
            aria-label="Search fleet devices"
            placeholder="Search devices…"
            maxLength={512}
            value={current.search}
            onChange={(event) => onSearch(event.target.value)}
          />
          {current.search && (
            <InputGroupAddon align="inline-end">
              <InputGroupButton
                size="icon-xs"
                aria-label="Clear search"
                onClick={() => onSearch("")}
              >
                <X />
              </InputGroupButton>
            </InputGroupAddon>
          )}
        </InputGroup>

        <div className="flex flex-wrap items-center gap-2 sm:ml-auto sm:shrink-0">
          {filtered && (
            <Button
              variant="ghost"
              size="default"
              aria-label="Clear filters"
              title="Clear filters"
              onClick={onClear}
            >
              <X />
              <span className="hidden sm:inline">Clear filters</span>
            </Button>
          )}
          <Toggle
            variant="outline"
            size="default"
            aria-label="Favorites only"
            title="Show favorites only"
            pressed={current.favoritesOnly}
            disabled={!ready}
            onPressedChange={onFavoritesOnly}
            className="aria-pressed:text-warning"
          >
            <Star fill={current.favoritesOnly ? "currentColor" : "none"} />
            <span className="hidden sm:inline">Favorites</span>
          </Toggle>

          <FleetSortMenu current={current} onSort={onSort} />

          <SavedFleetViewsMenu
            ready={ready}
            preferences={preferences}
            onApply={onApply}
            setSaveOpen={setSaveOpen}
            onRemove={onRemove}
          />

          {columns.length > 0 && current.view === "table" && onToggleColumn && (
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <Button
                    variant="outline"
                    size="default"
                    title="Choose columns"
                    aria-label="View options"
                  />
                }
              >
                <Eye />
                <span className="hidden sm:inline">View</span>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-52">
                <DropdownMenuGroup>
                  <DropdownMenuLabel>Toggle columns</DropdownMenuLabel>
                  {columns.map((column) => (
                    <DropdownMenuCheckboxItem
                      key={column.id}
                      checked={column.visible}
                      onCheckedChange={() => onToggleColumn(column.id)}
                    >
                      {column.label}
                    </DropdownMenuCheckboxItem>
                  ))}
                </DropdownMenuGroup>
              </DropdownMenuContent>
            </DropdownMenu>
          )}

          {extraActions}
          {extraActions && (
            <div
              className="hidden h-5 w-px bg-border/70 md:block"
              aria-hidden="true"
            />
          )}

          {/* The table never renders on phones (useFleetTable forces the grid there),
              so the view switch is dead UI below md. */}
          <SegmentToggle
            label="Fleet view mode"
            className="hidden h-9 items-center rounded-lg border border-border/70 bg-transparent p-0.5 md:flex"
            value={current.view}
            onChange={onView}
            options={[
              {
                value: "grid",
                ariaLabel: "Grid view",
                title: "Grid view",
                label: <LayoutGrid className="size-4" />,
              },
              {
                value: "table",
                ariaLabel: "List view",
                title: "List view",
                label: <List className="size-4" />,
              },
            ]}
          />
        </div>
      </div>

      <SaveFleetViewDialog
        saveOpen={saveOpen}
        setSaveOpen={setSaveOpen}
        canSave={canSave}
        onSave={onSave}
        trimmed={trimmed}
        setName={setName}
        name={name}
        full={full}
      />
    </div>
  );
}

function SaveFleetViewDialog({
  saveOpen,
  setSaveOpen,
  canSave,
  onSave,
  trimmed,
  setName,
  name,
  full,
}: {
  saveOpen: boolean;
  setSaveOpen: import("react").Dispatch<
    import("react").SetStateAction<boolean>
  >;
  canSave: boolean;
  onSave: (name: string) => void;
  trimmed: string;
  setName: import("react").Dispatch<import("react").SetStateAction<string>>;
  name: string;
  full: boolean;
}) {
  return (
    <Dialog open={saveOpen} onOpenChange={setSaveOpen}>
      <DialogContent>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (!canSave) return;
            onSave(trimmed);
            setName("");
            setSaveOpen(false);
          }}
        >
          <DialogHeader>
            <DialogTitle>Save view</DialogTitle>
            <DialogDescription>
              Saves the current search, status, favorites, sort and layout.
            </DialogDescription>
          </DialogHeader>
          <Field>
            <FieldLabel htmlFor="fleet-view-name">View name</FieldLabel>
            <Input
              id="fleet-view-name"
              autoFocus
              maxLength={80}
              value={name}
              onChange={(event) => setName(event.target.value)}
            />
            <FieldDescription>
              {full
                ? "You already have 20 views. Remove one first."
                : "Saving an existing name replaces that view."}
            </FieldDescription>
          </Field>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => setSaveOpen(false)}
            >
              Cancel
            </Button>
            <Button type="submit" disabled={!canSave}>
              Save view
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function FleetSortMenu({
  current,
  onSort,
}: {
  current: Omit<SavedFleetView, "name">;
  onSort: (value: FleetSort) => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="outline"
            size="default"
            aria-label="Sort devices"
            title="Sort devices"
          />
        }
      >
        <ArrowDownUp />
        <span className="hidden sm:inline">
          {current.sort.key === DEFAULT_FLEET_SORT.key &&
          current.sort.direction === DEFAULT_FLEET_SORT.direction
            ? "Sort"
            : SORT_LABELS[current.sort.key]}
        </span>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-52">
        <DropdownMenuGroup>
          <DropdownMenuLabel>Sort by</DropdownMenuLabel>
          <DropdownMenuRadioGroup
            value={current.sort.key}
            onValueChange={(key) =>
              onSort({ ...current.sort, key: key as FleetSort["key"] })
            }
          >
            {(Object.keys(SORT_LABELS) as FleetSort["key"][]).map((key) => (
              <DropdownMenuRadioItem key={key} value={key}>
                {SORT_LABELS[key]}
              </DropdownMenuRadioItem>
            ))}
          </DropdownMenuRadioGroup>
        </DropdownMenuGroup>
        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          <DropdownMenuLabel>Order</DropdownMenuLabel>
          <DropdownMenuRadioGroup
            value={current.sort.direction}
            onValueChange={(direction) =>
              onSort({
                ...current.sort,
                direction: direction as FleetSort["direction"],
              })
            }
          >
            {(["asc", "desc"] as const).map((direction) => (
              <DropdownMenuRadioItem key={direction} value={direction}>
                {directionLabel(current.sort.key, direction)}
              </DropdownMenuRadioItem>
            ))}
          </DropdownMenuRadioGroup>
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function SavedFleetViewsMenu({
  ready,
  preferences,
  onApply,
  setSaveOpen,
  onRemove,
}: {
  ready: boolean;
  preferences: FleetPreferences;
  onApply: (view: SavedFleetView) => void;
  setSaveOpen: import("react").Dispatch<
    import("react").SetStateAction<boolean>
  >;
  onRemove: (name: string) => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="outline"
            size="default"
            title="Saved views"
            aria-label="Views"
            disabled={!ready}
          />
        }
      >
        <Bookmark />
        <span className="hidden sm:inline">Views</span>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-60">
        <DropdownMenuGroup>
          <DropdownMenuLabel>Saved views</DropdownMenuLabel>
          {preferences.views.length === 0 ? (
            <div className="px-1.5 py-1 text-xs text-muted-foreground">
              No saved views yet.
            </div>
          ) : (
            preferences.views.map((view) => (
              <DropdownMenuItem key={view.name} onClick={() => onApply(view)}>
                <Bookmark /> <span className="truncate">{view.name}</span>
              </DropdownMenuItem>
            ))
          )}
        </DropdownMenuGroup>
        <DropdownMenuSeparator />
        <DropdownMenuItem onClick={() => setSaveOpen(true)}>
          <BookmarkPlus /> Save current view…
        </DropdownMenuItem>
        {preferences.views.length > 0 && (
          <DropdownMenuSub>
            <DropdownMenuSubTrigger>
              <Trash2 /> Remove a view
            </DropdownMenuSubTrigger>
            <DropdownMenuSubContent>
              {preferences.views.map((view) => (
                <DropdownMenuItem
                  key={view.name}
                  variant="destructive"
                  onClick={() => onRemove(view.name)}
                >
                  {view.name}
                </DropdownMenuItem>
              ))}
            </DropdownMenuSubContent>
          </DropdownMenuSub>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
