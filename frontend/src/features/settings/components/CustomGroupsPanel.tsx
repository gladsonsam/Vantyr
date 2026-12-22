import { useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { HelpTip } from "@/components/common/HelpTip";
import { Switch } from "@/components/common/SettingsSwitch";
import { groupNameProblem, type CategoryDraft, type CustomGroup } from "../lib/categoryDraft";

const memberCount = (n: number) => `${n} ${n === 1 ? "category" : "categories"}`;

/** The "Groups" section of the category manager: add, rename, hide and delete groups. */
export function CustomGroupsPanel({
  draft,
  onAdd,
  onPatch,
  onDelete,
}: {
  draft: CategoryDraft;
  onAdd: (label: string) => void;
  onPatch: (index: number, patch: Partial<CustomGroup>) => void;
  onDelete: (index: number) => void;
}) {
  const { groups, ut1Cats } = draft;
  const [newGroupLabel, setNewGroupLabel] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const liveGroups = groups.filter((g) => !g.deleted);

  const add = () => {
    if (!newGroupLabel.trim()) return;
    const issue = groupNameProblem(draft, newGroupLabel);
    setProblem(issue);
    if (issue) return;
    onAdd(newGroupLabel);
    setNewGroupLabel("");
  };

  return (
    <section aria-labelledby="custom-groups-heading">
      <h3 id="custom-groups-heading" className="flex items-center gap-1.5 font-medium">
        Groups
        <HelpTip>A group counts several categories as one in analytics.</HelpTip>
      </h3>
      <div className="mt-2 flex flex-col gap-2 sm:flex-row">
        <Input
          value={newGroupLabel}
          onChange={(event) => {
            setNewGroupLabel(event.target.value);
            setProblem(null);
          }}
          placeholder="New group name"
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              add();
            }
          }}
          className="h-9"
          aria-label="New group name"
          aria-invalid={problem ? true : undefined}
          aria-describedby={problem ? "new-group-problem" : undefined}
        />
        <Button disabled={!newGroupLabel.trim()} onClick={add}>
          <Plus /> Add group
        </Button>
      </div>
      {problem ? (
        <p id="new-group-problem" role="alert" className="pt-2 text-sm text-destructive">
          {problem}
        </p>
      ) : null}
      {liveGroups.length > 0 ? (
        <ul className="divide-y divide-border/50 pt-2">
          {groups.map((g, idx) =>
            g.deleted ? null : (
              <li
                key={g.isNew ? `new:${g.key}` : g.id}
                className="grid grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-x-4 gap-y-1 py-2 text-sm sm:grid-cols-[minmax(0,1fr)_7rem_auto_auto]"
              >
                <Input
                  value={g.label}
                  onChange={(event) => onPatch(idx, { label: event.target.value })}
                  className="h-9"
                  aria-label={`Name of group ${g.key}`}
                  aria-invalid={g.label.trim() ? undefined : true}
                />
                <span className="hidden text-muted-foreground tabular-nums sm:block">
                  {g.isNew
                    ? "Not saved"
                    : memberCount(ut1Cats.filter((c) => c.groupId === g.id).length)}
                </span>
                <span className="flex items-center gap-2">
                  <Switch
                    checked={!g.hidden}
                    onCheckedChange={(checked) => onPatch(idx, { hidden: !checked })}
                    aria-label={`Show ${g.label || g.key} in analytics`}
                  />
                  <span aria-hidden="true" className="w-12 text-muted-foreground">
                    {g.hidden ? "Hidden" : "Shown"}
                  </span>
                </span>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className="text-muted-foreground"
                  aria-label={`Delete group ${g.label || g.key}`}
                  title="Delete"
                  onClick={() => onDelete(idx)}
                >
                  <Trash2 />
                </Button>
              </li>
            ),
          )}
        </ul>
      ) : null}
    </section>
  );
}
