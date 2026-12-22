import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { errorText } from "@/api";
import {
  networkQueries,
  useSetDesiredPolicyMutation,
  type GatewayStatus,
} from "@/api/queries/network";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { reportedRevisionLabel, revisionLabel } from "./gatewayStatusLib";

/** Which saved policy this gateway should run. A line under it says so while it runs another one. */
export function GatewayPolicyRow({
  household,
  status,
  canAssign,
}: {
  household: string;
  status: GatewayStatus;
  canAssign: boolean;
}) {
  const { gateway, desired, observation } = status;
  const policies = useQuery(networkQueries.policies(household, { limit: 50 }));
  const assign = useSetDesiredPolicyMutation(household);
  const [choice, setChoice] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const saved = (policies.data?.policies ?? []).map((policy) => policy.revision);
  const revisions =
    desired && !saved.includes(desired.revision) ? [desired.revision, ...saved] : saved;
  const running = reportedRevisionLabel(observation?.reportedAppliedRevision ?? null);
  const behind = desired !== null && running !== revisionLabel(desired.revision);
  const changed = choice !== null && Number(choice) !== desired?.revision;

  const confirm = async () => {
    if (choice === null) return;
    setError(null);
    try {
      await assign.mutateAsync({ gateway: gateway.id, revision: Number(choice) });
      setConfirming(false);
      setChoice(null);
    } catch (e) {
      setError(errorText(e));
    }
  };

  return (
    <SettingsRow label="Policy" description={behind ? `Running now: ${running}` : undefined}>
      {canAssign ? (
        <div className="flex w-full items-center gap-2">
          <PolicySelect
            value={choice ?? (desired ? String(desired.revision) : null)}
            revisions={revisions}
            onChange={setChoice}
          />
          {changed ? <Button onClick={() => setConfirming(true)}>Assign</Button> : null}
        </div>
      ) : (
        <span className="text-sm">{revisionLabel(desired?.revision)}</span>
      )}
      <AssignDialog
        open={confirming}
        title={`Run ${revisionLabel(Number(choice))} on ${gateway.label}?`}
        error={error}
        pending={assign.isPending}
        onOpenChange={setConfirming}
        onConfirm={() => void confirm()}
      />
    </SettingsRow>
  );
}

function PolicySelect({
  value,
  revisions,
  onChange,
}: {
  value: string | null;
  revisions: number[];
  onChange: (value: string | null) => void;
}) {
  return (
    <Select
      value={value}
      onValueChange={(v) => onChange(v as string | null)}
      disabled={revisions.length === 0}
    >
      <SelectTrigger className="w-full" aria-label="Policy for this gateway">
        <SelectValue placeholder={revisions.length ? "Choose a policy" : "No saved policies"} />
      </SelectTrigger>
      <SelectContent>
        {revisions.map((revision) => (
          <SelectItem key={revision} value={String(revision)}>
            {revisionLabel(revision)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function AssignDialog({
  open,
  title,
  error,
  pending,
  onOpenChange,
  onConfirm,
}: {
  open: boolean;
  title: string;
  error: string | null;
  pending: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={(next) => !pending && onOpenChange(next)}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
        </DialogHeader>
        {error ? (
          <p role="alert" className="text-sm text-destructive">
            {error}
          </p>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)} disabled={pending}>
            Cancel
          </Button>
          <Button onClick={onConfirm} disabled={pending}>
            {pending ? <Spinner /> : null}
            Assign
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
