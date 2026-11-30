import { Plus, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import type { NetworkPolicyEffect } from "@/api/types/network";
import {
  MATCHER_LABEL,
  isPathKind,
  newRule,
  type EditorRule,
  type SupportedMatcherKind,
} from "./policyDraft";

const KINDS = Object.keys(MATCHER_LABEL) as SupportedMatcherKind[];

export function RuleRow({
  rule,
  denyOnly,
  error,
  onChange,
  onRemove,
}: {
  rule: EditorRule;
  denyOnly: boolean;
  error: string | undefined;
  onChange: (next: EditorRule) => void;
  onRemove: () => void;
}) {
  // Show an error once something is typed; an untouched empty row is summarised below instead.
  const shown =
    error && (rule.value !== "" || rule.host !== "" || rule.reason !== "") ? error : null;
  const path = isPathKind(rule.kind);
  return (
    <li className="space-y-2 py-3">
      <div className="grid gap-2 md:grid-cols-[11rem_minmax(0,1fr)_6.5rem_auto] md:items-center">
        <Select
          value={rule.kind}
          onValueChange={(v) => {
            if (!v) return;
            const next = v as SupportedMatcherKind;
            // Moving between a domain and a page address keeps what was typed as the host.
            if (isPathKind(next) && !path)
              onChange({ ...rule, kind: next, host: rule.value, value: "" });
            else if (!isPathKind(next) && path)
              onChange({ ...rule, kind: next, value: rule.host, host: "" });
            else onChange({ ...rule, kind: next });
          }}
        >
          <SelectTrigger aria-label="Match" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {KINDS.map((k) => (
              <SelectItem key={k} value={k}>
                {MATCHER_LABEL[k]}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {path ? (
          <div className="grid gap-2 sm:grid-cols-2">
            <Input
              aria-label="Host"
              aria-invalid={shown ? true : undefined}
              placeholder="example.com"
              autoComplete="off"
              spellCheck={false}
              value={rule.host}
              onChange={(e) => onChange({ ...rule, host: e.target.value.trim() })}
            />
            <Input
              aria-label="Path"
              aria-invalid={shown ? true : undefined}
              placeholder="/watch"
              autoComplete="off"
              spellCheck={false}
              value={rule.value}
              onChange={(e) => onChange({ ...rule, value: e.target.value.trim() })}
            />
          </div>
        ) : (
          <Input
            aria-label="Domain"
            aria-invalid={shown ? true : undefined}
            placeholder="example.com"
            autoComplete="off"
            spellCheck={false}
            value={rule.value}
            onChange={(e) => onChange({ ...rule, value: e.target.value.trim() })}
          />
        )}
        {denyOnly ? (
          <span className="text-sm text-muted-foreground">Block</span>
        ) : (
          <Select
            value={rule.effect}
            onValueChange={(v) => v && onChange({ ...rule, effect: v as NetworkPolicyEffect })}
          >
            <SelectTrigger aria-label="Action" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="deny">Block</SelectItem>
              <SelectItem value="allow">Allow</SelectItem>
            </SelectContent>
          </Select>
        )}
        <Button variant="ghost" size="icon-sm" aria-label="Remove rule" onClick={onRemove}>
          <X />
        </Button>
      </div>
      <Input
        aria-label="Reason"
        placeholder="Reason (optional)"
        value={rule.reason}
        onChange={(e) => onChange({ ...rule, reason: e.target.value })}
      />
      {path ? (
        <p className="text-xs text-muted-foreground">
          Applies to web requests only, never to DNS lookups. The part after a ? is never matched,
          and a page you can only see inside a secure connection needs HTTPS inspection to be seen
          at all.
        </p>
      ) : null}
      {rule.schedule ? (
        <p className="text-xs text-muted-foreground">
          Keeps the schedule it had in the revision you started from. Editing schedules is not
          supported here yet.
        </p>
      ) : null}
      {shown ? (
        <p role="alert" className="text-xs font-medium text-destructive">
          {shown}
        </p>
      ) : null}
    </li>
  );
}

export function RuleList({
  rules,
  denyOnly,
  errors,
  prefix,
  newEffect = "deny",
  onChange,
}: {
  rules: EditorRule[];
  denyOnly: boolean;
  errors: Record<string, string>;
  prefix: string;
  /** The action a freshly added rule starts with. */
  newEffect?: NetworkPolicyEffect;
  onChange: (rules: EditorRule[]) => void;
}) {
  return (
    <div>
      {rules.length > 0 ? (
        <ul className="divide-y divide-border/50">
          {rules.map((rule, i) => (
            <RuleRow
              key={rule.id}
              rule={rule}
              denyOnly={denyOnly}
              error={errors[rule.id]}
              onChange={(next) => onChange(rules.map((r, j) => (j === i ? next : r)))}
              onRemove={() => onChange(rules.filter((_, j) => j !== i))}
            />
          ))}
        </ul>
      ) : (
        <p className="py-2 text-sm text-muted-foreground">No rules.</p>
      )}
      <Button
        variant="outline"
        size="sm"
        className="mt-2"
        onClick={() => onChange([...rules, newRule(prefix, newEffect)])}
      >
        <Plus /> Add rule
      </Button>
    </div>
  );
}
