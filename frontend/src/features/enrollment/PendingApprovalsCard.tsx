import { Fragment, useMemo, useState, type ReactNode } from "react";
import { ShieldQuestion } from "lucide-react";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Field, FieldLabel } from "@vantyr/ui/components/field";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionCard } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";

export type PendingAgentClaim = {
  id: string;
  status: "pending" | "approved" | "rejected" | "expired";
  requested_name: string;
  hostname: string | null;
  os?: string | null;
  agent_version: string | null;
  client_ip: string | null;
  discovered_server?: string | null;
  created_at: string;
};

const version = (claim: PendingAgentClaim) =>
  claim.agent_version ? `v${claim.agent_version.replace(/^v/i, "")}` : null;

/** What the device says about itself, checked before letting it in. Unknown facts are left out. */
function ClaimFacts({ claim }: { claim: PendingAgentClaim }) {
  const facts: [string, ReactNode][] = [
    ["Host", claim.hostname],
    ["Address", claim.client_ip],
    ["Agent", version(claim)],
    ["First seen", <TimeAgo iso={claim.created_at} />],
  ];
  return (
    <dl className="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-4 gap-y-1.5 text-sm">
      {facts
        .filter(([, value]) => value)
        .map(([label, value]) => (
          <Fragment key={label}>
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="truncate">{value}</dd>
          </Fragment>
        ))}
    </dl>
  );
}

function ClaimRow({
  claim,
  onApprove,
  onReject,
}: {
  claim: PendingAgentClaim;
  onApprove: () => void;
  onReject: () => void;
}) {
  return (
    <li className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 px-5 py-2.5 text-sm sm:grid-cols-[minmax(0,1fr)_minmax(0,8rem)_5rem_auto]">
      <span
        className="truncate font-medium"
        title={
          claim.hostname && claim.hostname !== claim.requested_name ? claim.hostname : undefined
        }
      >
        {claim.requested_name}
      </span>
      <span className="hidden truncate text-muted-foreground sm:block">{claim.client_ip}</span>
      <span className="col-start-1 text-muted-foreground sm:col-start-3">
        <TimeAgo iso={claim.created_at} />
      </span>
      <span className="col-start-2 row-span-2 row-start-1 flex gap-2 sm:col-start-4 sm:row-span-1">
        <Button
          size="sm"
          variant="outline"
          aria-label={`Reject ${claim.requested_name}`}
          onClick={onReject}
        >
          Reject
        </Button>
        <Button size="sm" aria-label={`Approve ${claim.requested_name}`} onClick={onApprove}>
          Approve
        </Button>
      </span>
    </li>
  );
}

interface Props {
  claims: PendingAgentClaim[];
  loading?: boolean;
  onRefresh?: () => void | Promise<void>;
  onApprove: (claim: PendingAgentClaim, agentName: string) => void | Promise<void>;
  onReject: (claim: PendingAgentClaim) => void | Promise<void>;
}

export function PendingApprovalsCard({
  claims,
  loading = false,
  onRefresh,
  onApprove,
  onReject,
}: Props) {
  const pending = useMemo(() => claims.filter((claim) => claim.status === "pending"), [claims]);
  const [approveClaim, setApproveClaim] = useState<PendingAgentClaim | null>(null);
  const [rejectClaim, setRejectClaim] = useState<PendingAgentClaim | null>(null);
  const [agentName, setAgentName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  if (pending.length === 0) return null;

  const close = () => {
    if (busy) return;
    setApproveClaim(null);
    setRejectClaim(null);
    setError(null);
  };
  const run = async (action: () => void | Promise<void>, done: () => void) => {
    setBusy(true);
    setError(null);
    try {
      await action();
      done();
    } catch (e: unknown) {
      setError(String((e as { message?: string })?.message ?? e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <SectionCard
        rows
        title={
          <span className="flex items-center gap-2">
            <ShieldQuestion aria-hidden="true" className="size-4 text-warning" />
            Waiting for approval
          </span>
        }
        count={pending.length > 1 ? pending.length : undefined}
        action={
          onRefresh ? (
            <RefreshButton onClick={() => void onRefresh()} loading={loading} />
          ) : undefined
        }
      >
        <ul className="divide-y divide-border/50">
          {pending.map((claim) => (
            <ClaimRow
              key={claim.id}
              claim={claim}
              onApprove={() => {
                setAgentName(claim.requested_name);
                setApproveClaim(claim);
              }}
              onReject={() => setRejectClaim(claim)}
            />
          ))}
        </ul>
      </SectionCard>

      <Dialog open={approveClaim !== null} onOpenChange={(open) => !open && close()}>
        <DialogContent className="sm:max-w-md">
          <form
            className="grid gap-4"
            onSubmit={(event) => {
              event.preventDefault();
              if (!approveClaim) return;
              void run(
                () => onApprove(approveClaim, agentName.trim() || approveClaim.requested_name),
                () => setApproveClaim(null),
              );
            }}
          >
            <DialogHeader>
              <DialogTitle>Approve device</DialogTitle>
            </DialogHeader>
            {approveClaim && (
              <>
                <Field>
                  <FieldLabel htmlFor="approve-agent-name">Device name</FieldLabel>
                  <Input
                    id="approve-agent-name"
                    autoFocus
                    value={agentName}
                    onChange={(event) => setAgentName(event.target.value)}
                  />
                </Field>
                <ClaimFacts claim={approveClaim} />
              </>
            )}
            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
            <DialogFooter>
              <Button type="button" variant="outline" disabled={busy} onClick={close}>
                Cancel
              </Button>
              <Button type="submit" disabled={busy}>
                {busy && <Spinner />} Approve
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <AlertDialog open={rejectClaim !== null} onOpenChange={(open) => !open && close()}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              Reject {rejectClaim?.requested_name ?? "this device"}?
            </AlertDialogTitle>
          </AlertDialogHeader>
          {rejectClaim ? <ClaimFacts claim={rejectClaim} /> : null}
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={busy}
              onClick={() =>
                rejectClaim &&
                void run(
                  () => onReject(rejectClaim),
                  () => setRejectClaim(null),
                )
              }
            >
              {busy && <Spinner />} Reject
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
