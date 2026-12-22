import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import type { PolicyRule, PolicySnapshot } from "@/features/network/runtime/types";
import { usePolicyQuery } from "@/features/network/runtime/useRuntimeQueries";
import { cn } from "@/lib/utils";
import { useDevice } from "../deviceContext";
import type { DevicePerson } from "../lib/deviceModel";
import { matchText } from "../lib/format";

const FIRST = 6;

interface AppliedRule {
  rule: PolicyRule;
  /** Whose rule it is, as the row says it. */
  owner: string;
}

/** Every rule that reaches this device: its own, those of the people on it, then the household's. */
function rulesFor(
  applied: PolicySnapshot,
  deviceId: string,
  people: DevicePerson[],
): AppliedRule[] {
  const own = applied.deviceDefaults.find((s) => s.scopeId === deviceId)?.rules ?? [];
  const personal = people.flatMap(({ person }) =>
    applied.personRules
      .filter((s) => s.scopeId === person.id)
      .flatMap((s) => s.rules.map((rule) => ({ rule, owner: person.display_name }))),
  );
  return [
    ...own.map((rule) => ({ rule, owner: "This device" })),
    ...personal,
    ...applied.baseline.map((rule) => ({ rule, owner: "Everyone" })),
  ];
}

export function DeviceRules({ deviceId }: { deviceId: string }) {
  const [open, setOpen] = useState(false);
  const { people } = useDevice();
  const query = usePolicyQuery();
  if (query.isError)
    return <LoadFailedCard message="Couldn’t load rules" onRetry={() => void query.refetch()} />;
  if (query.data?.state !== "ready") return null;
  const { applied, proposal } = query.data.data;
  if (!applied) return null;
  const rules = rulesFor(applied, deviceId, people);
  const waiting = Boolean(proposal && proposal.revision > applied.revision);
  return (
    <SectionCard
      rows
      title="Rules"
      count={rules.length || undefined}
      help={`Anything without a rule is ${applied.defaultEffect === "allow" ? "allowed" : "blocked"}. A person’s rules count only while they are signed in here.`}
      action={
        waiting ? <span className="text-sm text-warning">Changes not applied yet</span> : null
      }
    >
      {rules.length === 0 ? <SectionEmpty>No rules</SectionEmpty> : null}
      {(open ? rules : rules.slice(0, FIRST)).map(({ rule, owner }) => (
        <div key={`${owner}-${rule.id}`} className="flex items-center gap-4 px-5 py-2.5 text-sm">
          <span
            className={cn(
              "w-12 shrink-0",
              rule.effect === "deny" ? "text-destructive" : "text-success",
            )}
          >
            {rule.effect === "deny" ? "Block" : "Allow"}
          </span>
          <span className="min-w-0 flex-1 truncate" title={rule.reason || undefined}>
            {matchText(rule.match)}
          </span>
          <span className="shrink-0 text-muted-foreground">{owner}</span>
        </div>
      ))}
      {rules.length > FIRST ? (
        <div className="px-2 py-2">
          <Button
            variant="ghost"
            size="sm"
            className="text-muted-foreground"
            onClick={() => setOpen(!open)}
          >
            {open ? "Show fewer" : `Show all ${rules.length}`}
          </Button>
        </div>
      ) : null}
    </SectionCard>
  );
}
