import { useEffect, useRef, useState } from "react";
import {
  ArrowDownUp,
  Bookmark,
  BookmarkPlus,
  Columns3,
  Ellipsis,
  LayoutGrid,
  List,
  Search,
  Star,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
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
import { Field, FieldDescription, FieldLabel } from "@vantyr/ui/components/field";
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
import { DEFAULT_FLEET_SORT, type FleetSort } from "@/features/fleet/lib/fleetSort";

const SORT_LABELS: Record<FleetSort["key"], string> = {
  connectivity: "Connectivity",
  name: "Name",
  last_seen: "Last seen",
  first_seen: "Date added",
  agent_version: "Agent version",
};

function directionLabel(key: FleetSort["key"], direction: FleetSort["direction"]) {
  if (key === "connectivity") return direction === "asc" ? "Online first" : "Offline first";
  if (key === "last_seen" || key === "first_seen")
    return direction === "asc" ? "Oldest first" : "Newest first";
  if (key === "agent_version") return direction === "asc" ? "Lowest first" : "Highest first";
  return direction === "asc" ? "A–Z" : "Z–A";
}

export type StatusCounts = Record<FleetStatusFilter, number>;

interface Props {
  /** Opens the list of removed devices, for those who can restore one. */
  onShowRemoved?: () => void;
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
  onShowRemoved,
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
    preferences.views.length >= 20 && !preferences.views.some((view) => view.name === trimmed);
  const canSave = ready && Boolean(trimmed) && !full && current.search.length <= 512;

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
            <TabsList variant="line" aria-label="Device status" className="h-11! w-max gap-2 p-0">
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
            placeholder="Search devices"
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
            className="size-9 px-0 aria-pressed:text-warning"
            aria-label="Favorites only"
            title="Favorites only"
            pressed={current.favoritesOnly}
            disabled={!ready}
            onPressedChange={onFavoritesOnly}
          >
            <Star fill={current.favoritesOnly ? "currentColor" : "none"} />
          </Toggle>

          <FleetSortMenu current={current} onSort={onSort} />

          <MoreMenu
            ready={ready}
            preferences={preferences}
            onApply={onApply}
            setSaveOpen={setSaveOpen}
            onRemove={onRemove}
            onShowRemoved={onShowRemoved}
            columns={current.view === "table" ? columns : []}
            onToggleColumn={onToggleColumn}
          />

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
  setSaveOpen: import("react").Dispatch<import("react").SetStateAction<boolean>>;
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
            {full ? (
              <FieldDescription>You already have 20 views. Remove one first.</FieldDescription>
            ) : null}
          </Field>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setSaveOpen(false)}>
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
          <Button variant="outline" size="default" aria-label="Sort devices" title="Sort devices" />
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
            onValueChange={(key) => onSort({ ...current.sort, key: key as FleetSort["key"] })}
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

/** Everything about the list that is not used every day: saved views, columns, removed devices. */
function MoreMenu({
  ready,
  preferences,
  onApply,
  setSaveOpen,
  onRemove,
  onShowRemoved,
  columns,
  onToggleColumn,
}: Pick<Props, "ready" | "preferences" | "onApply" | "onRemove" | "onShowRemoved"> & {
  setSaveOpen: (open: boolean) => void;
  columns: NonNullable<Props["columns"]>;
  onToggleColumn: Props["onToggleColumn"];
}) {
  const { views } = preferences;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button variant="outline" size="icon" title="More" aria-label="More list options" />
        }
      >
        <Ellipsis />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-52">
        {views.length > 0 ? (
          <>
            <DropdownMenuGroup>
              <DropdownMenuLabel>Views</DropdownMenuLabel>
              {views.map((view) => (
                <DropdownMenuItem key={view.name} onClick={() => onApply(view)}>
                  <Bookmark /> <span className="truncate">{view.name}</span>
                </DropdownMenuItem>
              ))}
            </DropdownMenuGroup>
            <DropdownMenuSeparator />
          </>
        ) : null}
        <DropdownMenuItem disabled={!ready} onClick={() => setSaveOpen(true)}>
          <BookmarkPlus /> Save this view
        </DropdownMenuItem>
        {views.length > 0 ? (
          <DropdownMenuSub>
            <DropdownMenuSubTrigger>
              <Trash2 /> Remove a view
            </DropdownMenuSubTrigger>
            <DropdownMenuSubContent>
              {views.map((view) => (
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
        ) : null}
        {columns.length > 0 && onToggleColumn ? (
          <DropdownMenuSub>
            <DropdownMenuSubTrigger>
              <Columns3 /> Columns
            </DropdownMenuSubTrigger>
            <DropdownMenuSubContent>
              {columns.map((column) => (
                <DropdownMenuCheckboxItem
                  key={column.id}
                  checked={column.visible}
                  onCheckedChange={() => onToggleColumn(column.id)}
                >
                  {column.label}
                </DropdownMenuCheckboxItem>
              ))}
            </DropdownMenuSubContent>
          </DropdownMenuSub>
        ) : null}
        {onShowRemoved ? (
          <DropdownMenuItem onClick={onShowRemoved}>
            <Undo2 /> Removed devices
          </DropdownMenuItem>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
