import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard } from "@/components/common/SectionCard";
import { RuleGroup } from "@/features/devices/components/RuleList";
import { matchText } from "@/features/devices/lib/format";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { PolicyException, PolicySnapshot } from "@/features/network/runtime/types";
import { usePolicyQuery } from "@/features/network/runtime/useRuntimeQueries";
import { ProposalCard } from "./ProposalCard";

function Exceptions({ exceptions }: { exceptions: PolicyException[] }) {
  if (exceptions.length === 0) return null;
  return (
    <div>
      <h4 className="text-sm font-medium">Exceptions</h4>
      <ul className="mt-1 divide-y divide-border">
        {exceptions.map((exception) => (
          <li
            key={exception.id}
            title={`${exception.reason}. Approved by ${exception.approvedBy}.`}
            className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-1 py-3 text-sm"
          >
            <span className="flex min-w-0 flex-wrap items-baseline gap-x-3">
              <span>{exception.scopeLabel}</span>
              <span className="text-muted-foreground">{matchText(exception.match)}</span>
            </span>
            <span className="text-muted-foreground">
              Until <TimeAgo iso={exception.expiresAt} />
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function AppliedRules({ applied }: { applied: PolicySnapshot }) {
  const scopes = [
    { scopeId: "everyone", label: "Everyone", rules: applied.baseline },
    ...applied.deviceDefaults,
    ...applied.personRules,
  ].filter((scope) => scope.rules.length > 0);
  return (
    <SectionCard title="Rules in use" bodyClassName="space-y-6">
      {scopes.map((scope) => (
        <RuleGroup key={scope.scopeId} title={scope.label} rules={scope.rules} empty="" />
      ))}
      <Exceptions exceptions={applied.exceptions} />
      <p className="text-sm text-muted-foreground">
        Everything else is {applied.defaultEffect === "allow" ? "allowed" : "blocked"}.
      </p>
    </SectionCard>
  );
}

/** The rules the gateways enforce now, and any that are waiting. Servers that can't tell show nothing. */
export function RulesInUse() {
  const policy = usePolicyQuery();
  if (policy.isPending) return null;
  if (policy.isError) {
    return (
      <LoadFailedCard
        message="Couldn’t load the rules in use"
        onRetry={() => void policy.refetch()}
      />
    );
  }
  if (policy.data.state === "unavailable") return null;
  const { applied, proposal } = policy.data.data;
  const waiting = proposal && (!applied || proposal.revision > applied.revision);
  return (
    <>
      {waiting ? <ProposalCard applied={applied} proposal={proposal} /> : null}
      {applied ? <AppliedRules applied={applied} /> : null}
    </>
  );
}
