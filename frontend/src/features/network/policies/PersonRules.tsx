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
import { ComposerSection } from "./ComposerSection";
import { RuleList } from "./RuleEditor";
import { newRuleId, type EditorPerson } from "./policyDraft";

/** Rules for one person. They apply only while that exact person is signed in on an assigned device. */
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
    <ComposerSection
      title="Rules for a person"
      help="These only apply on a device where that person has signed in."
    >
      {people.map((person, i) => (
        <div key={person.key} className="space-y-3 border-b border-border/50 pb-4">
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
              type="button"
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
        type="button"
        variant="outline"
        size="sm"
        disabled={persons.data !== undefined && taken.size >= all.length && all.length > 0}
        onClick={() => onChange([...people, { key: newRuleId("person"), personId: "", rules: [] }])}
      >
        <Plus /> Add a person
      </Button>
    </ComposerSection>
  );
}
