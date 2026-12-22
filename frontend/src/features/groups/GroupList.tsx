import { Link } from "react-router-dom";
import { BellRing, MoreHorizontal, Pencil, Trash2, Users } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import type { AgentGroup } from "@/api/types";
import { cn } from "@/lib/utils";
import { plural } from "./groupSummary";

export type GroupAction = "members" | "rename" | "rule" | "delete";

interface GroupListProps {
  groups: AgentGroup[];
  /** Alert rules that target each group; null while unknown (the rule list is loading or failed). */
  ruleCounts: Map<string, number> | null;
  onAction: (group: AgentGroup, action: GroupAction) => void;
}

/** Fixed widths for the counts and actions keep the columns aligned; a phone stacks the facts under the name. */
const ROW_GRID =
  "grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-6 gap-y-1 px-5 md:grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)_6rem_7rem_9rem]";
/** A cell that drops to its own line on a phone. */
const FACT = "order-last text-muted-foreground tabular-nums md:order-none";

/** One line per group: name, description, what it holds, then its actions. */
export function GroupList({ groups, ruleCounts, onAction }: GroupListProps) {
  return (
    <div>
      <div
        aria-hidden
        className={cn(
          ROW_GRID,
          "hidden border-b border-border/50 py-2 text-xs font-medium text-muted-foreground md:grid",
        )}
      >
        <span>Name</span>
        <span>Description</span>
        <span>Devices</span>
        <span>Alert rules</span>
      </div>
      <ul aria-label="Agent groups" className="divide-y divide-border/50">
        {groups.map((g) => (
          <GroupRow
            key={g.id}
            group={g}
            ruleCount={ruleCounts?.get(g.id) ?? (ruleCounts ? 0 : null)}
            onAction={onAction}
          />
        ))}
      </ul>
    </div>
  );
}

function GroupRow({
  group: g,
  ruleCount,
  onAction,
}: {
  group: AgentGroup;
  /** Null while unknown, which is left blank rather than shown as "no rules". */
  ruleCount: number | null;
  onAction: (group: AgentGroup, action: GroupAction) => void;
}) {
  const description = g.description.trim();
  return (
    <li className={cn(ROW_GRID, "py-2.5 text-sm transition-colors hover:bg-muted/40")}>
      <h3 className="truncate font-medium" title={g.name}>
        {g.name}
      </h3>
      <p
        className={cn(FACT, "col-span-2 truncate md:col-span-1", !description && "max-md:hidden")}
        title={description || undefined}
      >
        {description}
      </p>
      <p className={cn(FACT, "whitespace-nowrap")}>
        {g.member_count}
        <span className="md:sr-only"> {g.member_count === 1 ? "device" : "devices"}</span>
      </p>
      <p className={cn(FACT, "whitespace-nowrap")}>
        {ruleCount ? (
          <Link
            to="/rules"
            aria-label={plural(ruleCount, "alert rule")}
            className="rounded-sm underline-offset-4 outline-none hover:text-foreground hover:underline focus-visible:ring-2 focus-visible:ring-ring/50"
          >
            {ruleCount}
            <span className="md:hidden"> {ruleCount === 1 ? "alert rule" : "alert rules"}</span>
          </Link>
        ) : (
          <span className="max-md:hidden">{ruleCount}</span>
        )}
      </p>
      <div className="flex shrink-0 items-center justify-end gap-1">
        <Button
          variant="outline"
          size="sm"
          className="pointer-coarse:h-9"
          aria-label={`Members of ${g.name}`}
          onClick={() => onAction(g, "members")}
        >
          <Users /> Members
        </Button>
        <DropdownMenu>
          <DropdownMenuTrigger
            render={
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-muted-foreground hover:text-foreground pointer-coarse:size-9"
                aria-label={`More actions for ${g.name}`}
              />
            }
          >
            <MoreHorizontal />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-44">
            <DropdownMenuItem onClick={() => onAction(g, "rename")}>
              <Pencil /> Edit
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => onAction(g, "rule")}>
              <BellRing /> New alert rule
            </DropdownMenuItem>
            <DropdownMenuItem variant="destructive" onClick={() => onAction(g, "delete")}>
              <Trash2 /> Delete…
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </li>
  );
}
