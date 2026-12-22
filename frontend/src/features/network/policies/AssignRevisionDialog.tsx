import { useState } from "react";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { isApiError } from "@/api";
import { useSetDesiredPolicyMutation, type GatewayStatus } from "@/api/queries/network";
import { FormDialog } from "@/features/network/household/FormDialog";
import { CONFLICT_MESSAGE } from "./policyDraft";

/** Tells one gateway which revision to use. */
export function AssignRevisionDialog({
  household,
  revision,
  statuses,
  onAssigned,
  onClose,
}: {
  household: string;
  revision: number;
  statuses: GatewayStatus[];
  onAssigned?: () => void;
  onClose: () => void;
}) {
  const assign = useSetDesiredPolicyMutation(household);
  const choices = statuses.filter((s) => s.gateway.enabled && !s.gateway.revoked_at);
  const [gatewayId, setGatewayId] = useState(
    choices.length === 1 ? (choices[0]?.gateway.id ?? "") : "",
  );
  const chosen = choices.find((s) => s.gateway.id === gatewayId);
  const now = chosen?.desired?.revision;
  return (
    <FormDialog
      open
      onOpenChange={(open) => (open ? null : onClose())}
      title={`Assign revision ${revision}`}
      submitLabel="Assign"
      canSubmit={chosen !== undefined && now !== revision}
      disabledReason={choices.length === 0 ? "There is no active gateway to assign to." : undefined}
      onReset={() => undefined}
      onSubmit={async () => {
        try {
          await assign.mutateAsync({ gateway: gatewayId, revision });
          onAssigned?.();
        } catch (e) {
          if (isApiError(e) && e.status === 409) throw new Error(CONFLICT_MESSAGE, { cause: e });
          throw e;
        }
      }}
    >
      <div className="space-y-2">
        <Label htmlFor="assign-gateway">Gateway</Label>
        <Select value={gatewayId} onValueChange={(v) => setGatewayId(v ?? "")}>
          <SelectTrigger id="assign-gateway" className="w-full">
            <SelectValue placeholder="Choose a gateway" />
          </SelectTrigger>
          <SelectContent>
            {choices.map((s) => (
              <SelectItem key={s.gateway.id} value={s.gateway.id}>
                {s.gateway.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {now === undefined ? null : (
          <p className="text-[0.8125rem] text-muted-foreground">
            {now === revision ? "Already assigned to it." : `Replaces revision ${now}.`}
          </p>
        )}
      </div>
    </FormDialog>
  );
}
