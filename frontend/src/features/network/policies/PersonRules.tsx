import { useQuery } from "@tanstack/react-query";
import { Plus, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { networkQueries } from "@/api/queries/network";
import { HelpTip } from "@/components/common/HelpTip";
import { RuleList } from "./RuleEditor";
import { newRuleId, type EditorPerson } from "./policyDraft";

/**
 * Permanent rules for one person. They apply only while that exact person is verified on an assigned
 * device, so they never identify who is using a device and never apply to DNS-only traffic from a device
 * nobody has signed in on. Saving records the rules; it applies nothing.
 */
export function PersonRules({
  household,
  people,
  errors,
  ruleErrors,
  onChange,
}: {
  household: string;
  people: EditorPerson[];
  errors: Record<string, string>;
  ruleErrors: Record<string, string>;
  onChange: (next: EditorPerson[]) => void;
}) {
  const persons = useQuery(networkQueries.persons(household));
  const all = persons.data?.persons ?? [];
  const taken = new Set(people.map((p) => p.personId));
  return (
    <div className="space-y-3">
      <div className="flex items-center gap-1.5">
        <h4 className="text-sm font-medium">Rules for a person</h4>
        <HelpTip label="About person rules">
          These apply only while that person is verified on a device assigned to them. They do not
          tell you who is using a device, and they do nothing for a device nobody has signed in on.
          A person who has none of these rules follows the device’s profile.
        </HelpTip>
      </div>
      {people.length === 0 ? (
        <p className="text-sm text-muted-foreground">No person has rules of their own.</p>
      ) : null}
      {people.map((person, i) => (
        <div key={person.key} className="space-y-3 rounded-xl border border-border/70 px-4 py-3">
          <div className="flex items-center gap-2">
            <Select
              value={person.personId}
              onValueChange={(v) =>
                onChange(
                  people.map((p, j) => (j === i ? { ...p, personId: (v as string) ?? "" } : p)),
                )
              }
            >
              <SelectTrigger aria-label="Person" className="w-56">
                <SelectValue placeholder="Choose a person" />
              </SelectTrigger>
              <SelectContent>
                {all.map((p) => (
                  <SelectItem
                    key={p.id}
                    value={p.id}
                    disabled={taken.has(p.id) && p.id !== person.personId}
                  >
                    {p.display_name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label="Remove this person’s rules"
              onClick={() => onChange(people.filter((_, j) => j !== i))}
            >
              <X />
            </Button>
          </div>
          {errors[person.key] && person.personId !== "" ? (
            <p role="alert" className="text-xs font-medium text-destructive">
              {errors[person.key]}
            </p>
          ) : null}
          <RuleList
            rules={person.rules}
            denyOnly={false}
            errors={ruleErrors}
            prefix="person"
            onChange={(rules) => onChange(people.map((p, j) => (j === i ? { ...p, rules } : p)))}
          />
        </div>
      ))}
      <Button
        variant="outline"
        size="sm"
        disabled={persons.data !== undefined && taken.size >= all.length && all.length > 0}
        onClick={() => onChange([...people, { key: newRuleId("person"), personId: "", rules: [] }])}
      >
        <Plus /> Add rules for a person
      </Button>
    </div>
  );
}
