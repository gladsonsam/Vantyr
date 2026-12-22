import { useId, type ReactNode } from "react";
import { SlidersHorizontal, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import { Popover, PopoverContent, PopoverTrigger } from "@vantyr/ui/components/popover";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { actionChoices } from "./networkAuditText";

const ANY = "any";
const PAGE_SIZES = ["25", "50", "100", "200"] as const;

/** What the person has typed or picked, before the server has seen it. */
export interface AuditInputs {
  action: string;
  actor: string;
  from: string;
  to: string;
  pageSize: string;
}

export interface AuditInputProblems {
  actor: string | null;
  range: string | null;
}

/** The ways to narrow the audit, in the card's first row; dates sit behind the options button. */
export function AuditFilters({
  inputs,
  problems,
  seenActions,
  seenActors,
  onChange,
  onClear,
  children,
}: {
  inputs: AuditInputs;
  problems: AuditInputProblems;
  seenActions: string[];
  seenActors: string[];
  onChange: (patch: Partial<AuditInputs>) => void;
  onClear: () => void;
  /** Kept at the end of the row. */
  children?: ReactNode;
}) {
  const id = useId();
  const active = [inputs.action, inputs.actor, inputs.from, inputs.to].some(Boolean);
  const dated = Boolean(inputs.from || inputs.to);
  return (
    <div className="px-5 py-3">
      <div className="flex flex-wrap items-center gap-2">
        <Select
          value={inputs.action || ANY}
          onValueChange={(v) => onChange({ action: v === ANY || !v ? "" : v })}
        >
          <SelectTrigger aria-label="Change" className="w-60">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ANY}>All changes</SelectItem>
            {actionChoices(inputs.action ? [...seenActions, inputs.action] : seenActions).map(
              ({ value, label }) => (
                <SelectItem key={value} value={value}>
                  {label}
                </SelectItem>
              ),
            )}
          </SelectContent>
        </Select>
        <Input
          aria-label="Username"
          placeholder="Username"
          list={`${id}-actors`}
          className="w-44"
          value={inputs.actor}
          maxLength={128}
          autoComplete="off"
          aria-invalid={Boolean(problems.actor)}
          onChange={(event) => onChange({ actor: event.target.value })}
        />
        <datalist id={`${id}-actors`}>
          {seenActors.map((value) => (
            <option key={value} value={value} />
          ))}
        </datalist>
        <div className="ml-auto flex items-center gap-1">
          {active ? (
            <Button variant="ghost" size="sm" onClick={onClear}>
              <X /> Clear
            </Button>
          ) : null}
          <Popover>
            <PopoverTrigger
              render={
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className={dated ? "text-primary" : "text-muted-foreground"}
                  aria-label="Dates and options"
                  title="Dates and options"
                />
              }
            >
              <SlidersHorizontal />
            </PopoverTrigger>
            <PopoverContent align="end" className="w-72 space-y-4">
              <div className="space-y-2">
                <Label htmlFor={`${id}-from`}>From</Label>
                <Input
                  id={`${id}-from`}
                  type="datetime-local"
                  value={inputs.from}
                  max={inputs.to || undefined}
                  aria-invalid={Boolean(problems.range)}
                  onChange={(event) => onChange({ from: event.target.value })}
                />
              </div>
              <div className="space-y-2">
                <Label htmlFor={`${id}-to`}>To</Label>
                <Input
                  id={`${id}-to`}
                  type="datetime-local"
                  value={inputs.to}
                  min={inputs.from || undefined}
                  aria-invalid={Boolean(problems.range)}
                  onChange={(event) => onChange({ to: event.target.value })}
                />
              </div>
              <div className="space-y-2">
                <Label htmlFor={`${id}-size`}>Load at a time</Label>
                <Select
                  value={inputs.pageSize}
                  onValueChange={(v) => onChange({ pageSize: v ?? "50" })}
                >
                  <SelectTrigger id={`${id}-size`} className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {PAGE_SIZES.map((size) => (
                      <SelectItem key={size} value={size}>
                        {size}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </PopoverContent>
          </Popover>
          {children}
        </div>
      </div>
      {problems.actor || problems.range ? (
        <p role="alert" className="mt-2 text-sm text-destructive">
          {problems.actor ?? problems.range}
        </p>
      ) : null}
    </div>
  );
}
