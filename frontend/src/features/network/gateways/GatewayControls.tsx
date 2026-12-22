import { useState } from "react";
import { errorText } from "@/api";
import { useUpdateGatewayMutation } from "@/api/queries/network";
import type { NetworkGateway } from "@/api/types";
import SquishSwitch from "@/components/react-bits/SquishSwitch";
import { ConfirmActionDialog } from "@/features/rules/components/ConfirmActionDialog";
import { FormDialog } from "@/features/network/household/FormDialog";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";

const SWITCH = {
  trackColor: "var(--muted)",
  trackOnColor: "var(--primary)",
  thumbColor: "var(--foreground)",
  thumbOnColor: "var(--primary-foreground)",
} as const;

/** Rename a gateway from its detail page. Label edits stay allowed for a revoked gateway. */
export function RenameGatewayDialog({
  household,
  gateway,
}: {
  household: string;
  gateway: NetworkGateway;
}) {
  const update = useUpdateGatewayMutation(household);
  const [label, setLabel] = useState(gateway.label);
  const changed = label.trim() !== gateway.label;
  return (
    <FormDialog
      edit
      trigger="Rename"
      title="Rename gateway"
      submitLabel="Save"
      canSubmit={label.trim().length > 0 && changed}
      onSubmit={() => update.mutateAsync({ id: gateway.id, label: label.trim() })}
      onReset={() => setLabel(gateway.label)}
    >
      <div className="space-y-2">
        <Label htmlFor={`gateway-label-${gateway.id}`}>Name</Label>
        <Input
          id={`gateway-label-${gateway.id}`}
          value={label}
          onChange={(event) => setLabel(event.target.value)}
          maxLength={120}
          autoFocus
        />
      </div>
    </FormDialog>
  );
}

/** Turning off asks first. A revoked gateway can never be turned on again, so it gets no switch. */
export function GatewayEnabledRow({
  household,
  gateway,
}: {
  household: string;
  gateway: NetworkGateway;
}) {
  const update = useUpdateGatewayMutation(household);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const setEnabled = (enabled: boolean) => {
    setError(null);
    update.mutate(
      { id: gateway.id, enabled },
      {
        onError: (e) => setError(errorText(e)),
        onSettled: () => setConfirming(false),
      },
    );
  };

  return (
    <>
      <SettingsRow label="Enabled" layout="switch" error={error}>
        <SquishSwitch
          {...SWITCH}
          ariaLabel="Gateway enabled"
          checked={gateway.enabled}
          disabled={update.isPending}
          onChange={(next) => (next ? setEnabled(true) : setConfirming(true))}
        />
      </SettingsRow>
      <ConfirmActionDialog
        open={confirming}
        pending={update.isPending}
        title={`Turn off ${gateway.label}?`}
        confirmLabel="Turn off"
        destructive
        onClose={() => setConfirming(false)}
        onConfirm={() => setEnabled(false)}
      >
        It stops getting policy updates. Its tokens stay valid.
      </ConfirmActionDialog>
    </>
  );
}
