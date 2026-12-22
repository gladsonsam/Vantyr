import { useState } from "react";
import { Undo2 } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Button } from "@vantyr/ui/components/button";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { errorText, isApiError } from "@/api";
import {
  networkQueries,
  useOwnSessions,
  usePolicyCurrent,
  usePolicyMutations,
} from "@/api/queries/network";
import type {
  NetworkPolicyActionKind,
  NetworkPolicyException,
  NetworkPolicyExceptionScope,
} from "@/api/types";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { RowActions } from "@/features/network/components/RowActions";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { FormDialog } from "@/features/network/household/FormDialog";
import { useNow } from "@/features/network/lib/useNow";
import { RuleList } from "./RuleEditor";
import { ruleIssue, toApiRule, type EditorRule } from "./policyDraft";
import { approvalScopeText, rulesSummary } from "./policyViewLib";
import {
  useHouseholdNames,
  type HouseholdNames,
} from "@/features/network/components/useHouseholdNames";

const DURATIONS = [
  { secs: 900, label: "15 minutes" },
  { secs: 3600, label: "1 hour" },
  { secs: 4 * 3600, label: "4 hours" },
  { secs: 24 * 3600, label: "24 hours" },
] as const;

/** The most approvals the server removes in one go. */
const MAX_REMOVE = 64;

/** A readable message for a failed approval step: the server's text, plus what usually fixes it. */
function failure(error: unknown): string {
  if (isApiError(error) && error.status === 403) {
    return `${errorText(error)}. Sign in on one of your own devices to approve.`;
  }
  if (isApiError(error) && error.status === 409) {
    return `${errorText(error)}. Nothing was saved. Try again.`;
  }
  return errorText(error);
}

function CreateApprovalDialog({
  household,
  headRevision,
  onSaved,
}: {
  household: string;
  headRevision: number;
  onSaved: (revision: number) => void;
}) {
  const { createApproval } = usePolicyMutations(household);
  const sessions = useOwnSessions(household);
  const devices = useQuery(networkQueries.devices(household));
  const persons = useQuery(networkQueries.persons(household));
  const [sessionId, setSessionId] = useState("");
  const [kind, setKind] = useState<"device" | "person" | "device_action">("device");
  const [deviceId, setDeviceId] = useState("");
  const [personId, setPersonId] = useState("");
  const [action, setAction] = useState<NetworkPolicyActionKind>("http");
  const [duration, setDuration] = useState<number>(3600);
  const [rules, setRules] = useState<EditorRule[]>([]);

  // The clock follows every sign-in's end (new data, a different selection): a sign-in that ends while the
  // dialog is open drops out of the list, and the choice is checked again at submit.
  const now = useNow((sessions.data?.sessions ?? []).map((s) => s.expires_at));
  const live = (sessions.data?.sessions ?? []).filter(
    (s) => !s.ended_at && new Date(s.expires_at).getTime() > now,
  );
  const deviceList = devices.data?.devices ?? [];
  const personList = persons.data?.persons ?? [];

  const scope = approvalScope(kind, deviceId, personId, action);
  const ruleProblem = rules.map(ruleIssue).find((m) => m !== null) ?? null;
  const problem = approvalFormProblem(sessionId, scope, rules.length, ruleProblem);

  const reset = () => {
    setSessionId("");
    setDeviceId("");
    setPersonId("");
    setRules([]);
  };

  return (
    <FormDialog
      trigger="Add"
      title="Add a temporary approval"
      submitLabel="Add"
      canSubmit={problem === null && !createApproval.isPending}
      onReset={reset}
      onSubmit={async () => {
        if (!scope) return;
        // Eligibility again at the moment of saving; the server remains the authority.
        const chosen = (sessions.data?.sessions ?? []).find((s) => s.id === sessionId);
        if (!chosen || chosen.ended_at || new Date(chosen.expires_at).getTime() <= Date.now()) {
          setSessionId("");
          throw new Error("That sign-in has ended. Choose another one.");
        }
        try {
          const result = await createApproval.mutateAsync({
            origin_session_id: sessionId,
            scope,
            rules: rules.map(toApiRule),
            duration_secs: duration,
            expected_revision: headRevision,
          });
          if (result.policy_changed) onSaved(result.revision);
        } catch (e) {
          throw new Error(failure(e), { cause: e });
        }
      }}
    >
      <div className="grid gap-4">
        <ApprovalSigninSession
          live={live}
          household={household}
          sessionId={sessionId}
          setSessionId={setSessionId}
          deviceList={deviceList}
        />

        <ApprovalScopeFields
          kind={kind}
          setKind={setKind}
          personId={personId}
          setPersonId={setPersonId}
          personList={personList}
          deviceId={deviceId}
          setDeviceId={setDeviceId}
          deviceList={deviceList}
          action={action}
          setAction={setAction}
        />

        <div className="space-y-2">
          <Label htmlFor="approval-duration">For</Label>
          <Select value={String(duration)} onValueChange={(v) => setDuration(Number(v))}>
            <SelectTrigger id="approval-duration" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {DURATIONS.map((d) => (
                <SelectItem key={d.secs} value={String(d.secs)}>
                  {d.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        <div className="space-y-2">
          <p className="text-sm font-medium">Rules</p>
          <RuleList
            rules={rules}
            denyOnly={false}
            errors={{}}
            prefix="approval"
            newEffect="allow"
            onChange={setRules}
          />
          {ruleProblem && rules.length > 0 ? (
            <p role="alert" className="text-xs font-medium text-destructive">
              {ruleProblem}
            </p>
          ) : null}
        </div>
      </div>
    </FormDialog>
  );
}

/** When it ends, or that it already has. Whether it still counts is only known to the server. */
function ApprovalState({ approval, now }: { approval: NetworkPolicyException; now: number }) {
  if (approval.revoked_at)
    return (
      <span className="text-muted-foreground">
        Revoked <TimeAgo iso={approval.revoked_at} />
      </span>
    );
  if (Date.parse(approval.expires_at) > now)
    return (
      <span className="font-medium text-success">
        Ends <TimeAgo iso={approval.expires_at} />
      </span>
    );
  return (
    <span className="text-muted-foreground">
      Ended <TimeAgo iso={approval.expires_at} />
    </span>
  );
}

function ApprovalsTable({
  approvals,
  names,
  now,
  picked,
  onPick,
  onRevoke,
}: {
  approvals: NetworkPolicyException[];
  names: HouseholdNames;
  now: number;
  picked: ReadonlySet<string>;
  onPick: (id: string, on: boolean) => void;
  onRevoke: (approval: NetworkPolicyException) => Promise<void>;
}) {
  return (
    <Table className="[&_td]:px-5 [&_th]:px-5">
      <TableHeader>
        <TableRow className="hover:bg-transparent">
          <TableHead className="w-px">
            <span className="sr-only">Select</span>
          </TableHead>
          <TableHead>For</TableHead>
          <TableHead className="hidden w-full sm:table-cell">Rules</TableHead>
          <TableHead className="text-right">State</TableHead>
          <TableHead>
            <span className="sr-only">Actions</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {approvals.map((approval) => {
          const scope = approvalScopeText(approval.scope, names);
          const rules = rulesSummary(approval.rules);
          const live = !approval.revoked_at && Date.parse(approval.expires_at) > now;
          return (
            <TableRow key={approval.id}>
              <TableCell>
                <Checkbox
                  aria-label={`Select the approval for ${scope}`}
                  checked={picked.has(approval.id)}
                  onCheckedChange={(on) => onPick(approval.id, on)}
                />
              </TableCell>
              <TableCell className="font-medium whitespace-nowrap">{scope}</TableCell>
              <TableCell
                className="hidden max-w-0 truncate text-muted-foreground sm:table-cell"
                title={rules}
              >
                {rules}
              </TableCell>
              <TableCell className="text-right whitespace-nowrap">
                <ApprovalState approval={approval} now={now} />
              </TableCell>
              <TableCell className="w-px">
                {live ? (
                  <RowActions
                    name={`the approval for ${scope}`}
                    actions={[
                      {
                        label: "Revoke",
                        icon: <Undo2 />,
                        confirm: {
                          title: "Revoke this approval?",
                          detail: "Connections that are already open stay open.",
                        },
                        onSelect: () => onRevoke(approval),
                      },
                    ]}
                  />
                ) : null}
              </TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}

/** Time-limited exceptions to the policy. Adding, revoking or removing one saves a new revision. */
export function PolicyApprovals({
  household,
  onSaved,
}: {
  household: string;
  onSaved: (revision: number) => void;
}) {
  const current = usePolicyCurrent(household);
  const { revokeApproval, detachApprovals } = usePolicyMutations(household);
  const names = useHouseholdNames(household);
  const [error, setError] = useState<string | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [removing, setRemoving] = useState(false);
  // Approvals end on their own: the clock refreshes with new data and exactly when the next one ends.
  const now = useNow((current.data?.policy.policy.exceptions ?? []).map((a) => a.expires_at));

  if (current.isPending) return null;
  if (current.isError) {
    // With no policy saved yet there is nothing an approval could be added to.
    if (isApiError(current.error) && current.error.status === 404) return null;
    return (
      <SectionCard rows title="Temporary approvals">
        <SectionEmpty>Couldn’t load the approvals.</SectionEmpty>
      </SectionCard>
    );
  }
  const headRevision = current.data.policy.revision;
  const approvals = current.data.policy.policy.exceptions;

  const run = async (task: () => Promise<{ policy_changed: boolean; revision: number }>) => {
    setError(null);
    try {
      const result = await task();
      if (result.policy_changed) onSaved(result.revision);
    } catch (e) {
      setError(failure(e));
    }
  };
  const pick = (id: string, on: boolean) =>
    setPicked((prev) => {
      const next = new Set(prev);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });

  return (
    <SectionCard
      rows
      title="Temporary approvals"
      action={
        <>
          {picked.size > 0 ? (
            <Button
              variant="outline"
              size="sm"
              disabled={picked.size > MAX_REMOVE}
              title={picked.size > MAX_REMOVE ? `At most ${MAX_REMOVE} at a time` : undefined}
              onClick={() => setRemoving(true)}
            >
              Remove {picked.size}
            </Button>
          ) : null}
          <CreateApprovalDialog
            household={household}
            headRevision={headRevision}
            onSaved={onSaved}
          />
        </>
      }
    >
      {error ? (
        <p role="alert" className="px-5 py-3 text-sm font-medium text-destructive">
          {error}
        </p>
      ) : null}
      {approvals.length === 0 ? (
        <SectionEmpty>No temporary approvals</SectionEmpty>
      ) : (
        <ApprovalsTable
          approvals={approvals}
          names={names}
          now={now}
          picked={picked}
          onPick={pick}
          onRevoke={(approval) =>
            run(() =>
              revokeApproval.mutateAsync({ id: approval.id, expectedRevision: headRevision }),
            )
          }
        />
      )}
      <ConfirmDeleteDialog
        open={removing}
        pending={detachApprovals.isPending}
        title={`Remove ${picked.size} approval${picked.size === 1 ? "" : "s"}?`}
        confirmLabel="Remove"
        onClose={() => setRemoving(false)}
        onConfirm={() =>
          void run(() =>
            detachApprovals.mutateAsync({
              expected_revision: headRevision,
              approval_ids: [...picked],
            }),
          ).finally(() => {
            setRemoving(false);
            setPicked(new Set());
          })
        }
      >
        Only approvals that have ended can be removed.
      </ConfirmDeleteDialog>
    </SectionCard>
  );
}

function ApprovalScopeFields({
  kind,
  setKind,
  personId,
  setPersonId,
  personList,
  deviceId,
  setDeviceId,
  deviceList,
  action,
  setAction,
}: {
  kind: "person" | "device" | "device_action";
  setKind: import("react").Dispatch<
    import("react").SetStateAction<"person" | "device" | "device_action">
  >;
  personId: string;
  setPersonId: import("react").Dispatch<import("react").SetStateAction<string>>;
  personList: import("@/api/types").NetworkPerson[];
  deviceId: string;
  setDeviceId: import("react").Dispatch<import("react").SetStateAction<string>>;
  deviceList: import("@/api/types").NetworkDevice[];
  action: NetworkPolicyActionKind;
  setAction: import("react").Dispatch<import("react").SetStateAction<NetworkPolicyActionKind>>;
}) {
  return (
    <div className="space-y-2">
      <Label htmlFor="approval-kind">Who or what</Label>
      <Select value={kind} onValueChange={(v) => setKind((v as typeof kind) ?? "device")}>
        <SelectTrigger id="approval-kind" className="w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="device">A device</SelectItem>
          <SelectItem value="person">A person</SelectItem>
          <SelectItem value="device_action">One kind of traffic</SelectItem>
        </SelectContent>
      </Select>
      {kind === "person" ? (
        <Select value={personId} onValueChange={(v) => setPersonId((v as string) ?? "")}>
          <SelectTrigger aria-label="Person" className="w-full">
            <SelectValue placeholder="Choose a person" />
          </SelectTrigger>
          <SelectContent>
            {personList.map((p) => (
              <SelectItem key={p.id} value={p.id}>
                {p.display_name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : (
        <Select value={deviceId} onValueChange={(v) => setDeviceId((v as string) ?? "")}>
          <SelectTrigger aria-label="Device" className="w-full">
            <SelectValue placeholder="Choose a device" />
          </SelectTrigger>
          <SelectContent>
            {deviceList.map((d) => (
              <SelectItem key={d.id} value={d.id}>
                {d.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      {kind === "device_action" ? (
        <Select
          value={action}
          onValueChange={(v) => setAction((v as NetworkPolicyActionKind) ?? "http")}
        >
          <SelectTrigger aria-label="Kind of traffic" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="http">Web requests</SelectItem>
            <SelectItem value="dns">DNS lookups</SelectItem>
          </SelectContent>
        </Select>
      ) : null}
    </div>
  );
}

function ApprovalSigninSession({
  live,
  household,
  sessionId,
  setSessionId,
  deviceList,
}: {
  live: import("@/api/types").NetworkOwnSession[];
  household: string;
  sessionId: string;
  setSessionId: import("react").Dispatch<import("react").SetStateAction<string>>;
  deviceList: import("@/api/types").NetworkDevice[];
}) {
  return (
    <div className="space-y-2">
      <Label htmlFor="approval-session">Approve as</Label>
      {live.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          Sign in on one of your own devices first.{" "}
          <Link
            className="text-primary underline-offset-4 hover:underline"
            to={`/network/enroll/${household}`}
          >
            Set up a device
          </Link>
        </p>
      ) : (
        <Select value={sessionId} onValueChange={(v) => setSessionId((v as string) ?? "")}>
          <SelectTrigger id="approval-session" className="w-full">
            <SelectValue placeholder="Choose a sign-in" />
          </SelectTrigger>
          <SelectContent>
            {live.map((s) => (
              <SelectItem key={s.id} value={s.id}>
                {s.person_display_name} on{" "}
                {deviceList.find((d) => d.id === s.device_id)?.label ?? "an unknown device"}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
    </div>
  );
}

function approvalScope(
  kind: "device" | "person" | "device_action",
  deviceId: string,
  personId: string,
  action: NetworkPolicyActionKind,
): NetworkPolicyExceptionScope | null {
  return kind === "device" && deviceId
    ? { device: deviceId }
    : kind === "person" && personId
      ? { person: personId }
      : kind === "device_action" && deviceId
        ? { device_action: { device_id: deviceId, action } }
        : null;
}

function approvalFormProblem(
  sessionId: string,
  scope: NetworkPolicyExceptionScope | null,
  ruleCount: number,
  ruleProblem: string | null,
) {
  return !sessionId
    ? "Choose a sign-in."
    : !scope
      ? "Choose what the approval covers."
      : ruleCount === 0
        ? "Add at least one rule."
        : ruleCount > 128
          ? "At most 128 rules."
          : ruleProblem;
}
