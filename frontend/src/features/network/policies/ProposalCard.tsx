import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { SectionCard } from "@/components/common/SectionCard";
import { RuleGroup } from "@/features/devices/components/RuleList";
import { useEditPolicyMutation } from "@/features/network/runtime/useRuntimeQueries";
import type { PolicyRule, PolicySnapshot } from "@/features/network/runtime/types";

const allRules = (s: PolicySnapshot): PolicyRule[] => [
  ...s.baseline,
  ...s.deviceDefaults.flatMap((scope) => scope.rules),
  ...s.personRules.flatMap((scope) => scope.rules),
];

/**
 * The rules a saved but not yet used policy adds or removes. Only the demo can discard one: on a real
 * server a saved revision is permanent history.
 */
export function ProposalCard({
  applied,
  proposal,
}: {
  applied: PolicySnapshot | null;
  proposal: PolicySnapshot;
}) {
  const discard = useEditPolicyMutation();
  const [confirming, setConfirming] = useState(false);
  const before = new Set(applied ? allRules(applied).map((r) => r.id) : []);
  const after = new Set(allRules(proposal).map((r) => r.id));
  const added = allRules(proposal).filter((r) => !before.has(r.id));
  const removed = applied ? allRules(applied).filter((r) => !after.has(r.id)) : [];

  return (
    <SectionCard
      title="Waiting to be used"
      bodyClassName="space-y-6"
      action={
        <Button variant="outline" size="sm" onClick={() => setConfirming(true)}>
          Discard
        </Button>
      }
    >
      {added.length > 0 ? <RuleGroup title="Adds" rules={added} empty="" /> : null}
      {removed.length > 0 ? <RuleGroup title="Removes" rules={removed} empty="" /> : null}
      {added.length === 0 && removed.length === 0 ? (
        <p className="text-sm text-muted-foreground">No rule changes</p>
      ) : null}
      <ConfirmDeleteDialog
        open={confirming}
        pending={discard.isPending}
        title="Discard these changes?"
        confirmLabel="Discard"
        onClose={() => setConfirming(false)}
        onConfirm={() =>
          discard.mutate({ kind: "discard_proposal" }, { onSettled: () => setConfirming(false) })
        }
      />
    </SectionCard>
  );
}
