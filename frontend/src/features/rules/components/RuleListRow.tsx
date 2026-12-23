import type { ComponentType, ReactNode } from "react";
import { MoreHorizontal, Trash2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import { Switch } from "@/components/common/SettingsSwitch";
import { cn } from "@/lib/utils";

type Icon = ComponentType<{ className?: string; "aria-hidden"?: boolean }>;

/** The last column is a fixed width so every row's columns line up; a phone stacks the facts under the name. */
const ROW_GRID = "grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-6 gap-y-1 px-5";
const COLUMN_GRID: Record<number, string> = {
  1: "md:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)_7.5rem]",
  2: "md:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)_minmax(0,1fr)_7.5rem]",
  3: "md:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)_minmax(0,1fr)_minmax(0,1fr)_7.5rem]",
};

/** Column names over the rows of a rules card; `columns` excludes the switch and actions at the end. */
export function RuleTable({
  label,
  columns,
  children,
}: {
  label: string;
  columns: readonly string[];
  children: ReactNode;
}) {
  return (
    <div>
      <div
        aria-hidden
        className={cn(
          ROW_GRID,
          COLUMN_GRID[columns.length - 1],
          "hidden border-b border-border/50 py-2 text-xs font-medium text-muted-foreground md:grid",
        )}
      >
        {columns.map((column) => (
          <span key={column} className="truncate">
            {column}
          </span>
        ))}
      </div>
      <ul aria-label={label} className="divide-y divide-border/50">
        {children}
      </ul>
    </div>
  );
}

const scrollToRow = (row: HTMLLIElement | null) => row?.scrollIntoView({ block: "nearest" });

/**
 * One rule on one line: name, its facts under the matching column, then the switch and actions. The
 * switch shows what the server last confirmed, never a hopeful guess.
 */
export function RuleRow({
  enabled,
  linked = false,
  icon: Icon,
  switchLabel,
  switchDisabled,
  onToggle,
  title,
  facts,
  actions,
}: {
  enabled: boolean;
  /** The address points at this rule, so it is brought into view and marked. */
  linked?: boolean;
  icon: Icon;
  switchLabel: string;
  switchDisabled: boolean;
  onToggle: () => void;
  title: string;
  /** One per column after the name, in column order. */
  facts: { column: string; text: string; content?: ReactNode }[];
  actions: ReactNode;
}) {
  return (
    <li
      ref={linked ? scrollToRow : undefined}
      aria-current={linked || undefined}
      className={cn(
        ROW_GRID,
        COLUMN_GRID[facts.length],
        "py-2.5 text-sm transition-colors hover:bg-muted/40",
        linked && "bg-primary/10",
      )}
    >
      <div className="flex min-w-0 items-center gap-3">
        <Icon
          aria-hidden
          className={cn("size-4 shrink-0", enabled ? "text-primary" : "text-muted-foreground")}
        />
        <h3
          title={title}
          className={cn("truncate font-medium", !enabled && "text-muted-foreground")}
        >
          {title}
        </h3>
      </div>
      {facts.map((fact) => (
        <div
          key={fact.column}
          title={fact.text}
          className="order-last col-span-2 min-w-0 truncate pl-7 text-muted-foreground md:order-none md:col-span-1 md:pl-0"
        >
          <span className="sr-only">{fact.column}: </span>
          {fact.content ?? fact.text}
        </div>
      ))}
      <div className="flex shrink-0 items-center justify-end gap-1">
        <Switch
          className="mr-1.5 after:absolute after:-inset-1.5 after:content-['']"
          aria-label={switchLabel}
          checked={enabled}
          disabled={switchDisabled}
          onCheckedChange={onToggle}
        />
        {actions}
      </div>
    </li>
  );
}

/** An icon-only action at the end of a row. */
export function RuleAction({
  icon: Icon,
  label,
  onClick,
}: {
  icon: Icon;
  label: string;
  onClick: () => void;
}) {
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      className="text-muted-foreground hover:text-foreground pointer-coarse:size-9"
      aria-label={label}
      title={label}
      onClick={onClick}
    >
      <Icon />
    </Button>
  );
}

export interface RuleMenuItem {
  icon: Icon;
  label: string;
  disabled?: boolean;
  onClick: () => void;
}

/** The "…" menu at the end of a row: the less common actions, then deleting. */
export function RuleMenu({
  title,
  items = [],
  onDelete,
}: {
  title: string;
  items?: RuleMenuItem[];
  onDelete: () => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="ghost"
            size="icon-sm"
            className="text-muted-foreground hover:text-foreground pointer-coarse:size-9"
            aria-label={`More actions for ${title}`}
          />
        }
      >
        <MoreHorizontal />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        {items.map((item) => (
          <DropdownMenuItem key={item.label} disabled={item.disabled} onClick={item.onClick}>
            <item.icon /> {item.label}
          </DropdownMenuItem>
        ))}
        <DropdownMenuItem variant="destructive" onClick={onDelete}>
          <Trash2 /> Delete…
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
