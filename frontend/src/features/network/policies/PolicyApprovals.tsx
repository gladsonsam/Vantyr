import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Timer } from "lucide-react";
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
  PolicyApprovalResult,
  PolicyDetachResult,
} from "@/api/types";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { HelpTip } from "@/components/common/HelpTip";
import { SettingsCardBody, SettingsSection } from "@/features/network/components/SettingsSection";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { FormDialog } from "@/features/network/household/FormDialog";
import { useNow } from "@/features/network/lib/useNow";
import { RuleList } from "./RuleEditor";
import { ruleIssue, toApiRule, type EditorRule } from "./policyDraft";
import { RuleLines } from "./policyView";

/**
 * What the record itself says. "Not expired" is NOT "usable": whether an approval still counts also depends on
 * its approver's exact sign-in, binding and grant staying valid, which only the server can check, and which
 * leaves these stored fields unchanged when it ends.
 */
type State = "unexpired" | "expired" | "revoked";

function stateOf(approval: NetworkPolicyException, now: number): State {
  if (approval.revoked_at) return "revoked";
  return new Date(approval.expires_at).getTime() > now ? "unexpired" : "expired";
}

const STATE_TEXT: Record<State, { label: string; className: string }> = {
  unexpired: { label: "Not expired", className: "text-foreground" },
  expired: { label: "Expired", className: "text-muted-foreground" },
  revoked: { label: "Revoked", className: "text-warning" },
};

const DURATIONS = [
  { secs: 900, label: "15 minutes" },
  { secs: 3600, label: "1 hour" },
  { secs: 4 * 3600, label: "4 hours" },
  { secs: 24 * 3600, label: "24 hours" },
] as const;

/** A readable message for a failed approval step: the server's text, plus what usually fixes a 403 or 409. */
function failure(error: unknown): string {
  const text = errorText(error);
  if (isApiError(error) && error.status === 403) {
    return `${text}. Approving needs your own current identity-provider sign-in on an enrolled personal device; a local administrator can manage permanent rules but not approve.`;
  }
  if (isApiError(error) && error.status === 409) {
    return `${text}. Reload the current policy and try again; nothing was saved.`;
  }
  return text;
}

function ScopeText({
  scope,
  devices,
  persons,
}: {
  scope: NetworkPolicyExceptionScope;
  devices: Map<string, string>;
  persons: Map<string, string>;
}) {
  const short = (id: string) => `${id.slice(0, 8)}…`;
  if ("device" in scope) return <>Device {devices.get(scope.device) ?? short(scope.device)}</>;
  if ("person" in scope) return <>Person {persons.get(scope.person) ?? short(scope.person)}</>;
  const { device_id, action } = scope.device_action;
  return (
    <>
      {action === "http" ? "Web requests" : action === "dns" ? "DNS lookups" : action} on{" "}
      {devices.get(device_id) ?? short(device_id)}
    </>
  );
}

/** What a saved approval change did, in words that never say it is applied. */
function Outcome({ message }: { message: string }) {
  return (
    <p role="status" className="text-[0.8125rem] text-muted-foreground">
      {message}
    </p>
  );
}

function CreateApprovalDialog({
  household,
  headRevision,
  onSaved,
}: {
  household: string;
  headRevision: number;
  onSaved: (message: string) => void;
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
      trigger="New temporary approval"
      title="Temporary approval"
      description="A time-limited exception saved with the policy. It is a proposal: nothing applies it until a gateway is told to use the new revision."
      submitLabel="Save approval"
      canSubmit={problem === null && !createApproval.isPending}
      onReset={reset}
      onSubmit={async () => {
        if (!scope) return;
        // Eligibility again at the moment of saving; the server remains the authority.
        const chosen = (sessions.data?.sessions ?? []).find((s) => s.id === sessionId);
        if (!chosen || chosen.ended_at || new Date(chosen.expires_at).getTime() <= Date.now()) {
          setSessionId("");
          throw new Error("That sign-in has ended. Choose a current verified sign-in.");
        }
        try {
          const result = await createApproval.mutateAsync({
            origin_session_id: sessionId,
            scope,
            rules: rules.map(toApiRule),
            duration_secs: duration,
            expected_revision: headRevision,
          });
          onSaved(describeApproval(result));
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
          <p className="text-xs text-muted-foreground">
            Never longer than your sign-in has left. After it ends the server stops counting the
            approval; it stays in history.
          </p>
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

function describeRevoke(result: PolicyApprovalResult): string {
  return result.policy_changed
    ? `Revoked. The server refuses this approval from now on, and revision ${result.revision} no longer lists it; that does not move any gateway’s desired revision.`
    : `Already revoked; nothing changed (revision ${result.revision}).`;
}

function describeApproval(result: PolicyApprovalResult): string {
  return result.policy_changed
    ? `Saved as revision ${result.revision}. Not applied: assign that revision to a gateway from History.`
    : `No change to the policy (revision ${result.revision}${result.ledger_changed ? "; the approval record changed" : ""}).`;
}

function describeDetach(result: PolicyDetachResult): string {
  return result.policy_changed
    ? `Removed ${result.detached_ids.length} approval${result.detached_ids.length === 1 ? "" : "s"} from revision ${result.revision}. Not applied until a gateway is told to use it.`
    : `Nothing to remove (revision ${result.revision} unchanged).`;
}

/**
 * Temporary approvals saved in the current policy revision. An approval is a time-limited exception
 * that only counts while its approver's exact sign-in lives; after that the server stops counting it but it stays
 * in history. Every action here saves a proposal: none applies anything or moves a gateway.
 */
export function PolicyApprovals({ household }: { household: string }) {
  const current = usePolicyCurrent(household);
  const { revokeApproval, detachApprovals } = usePolicyMutations(household);
  const devices = useQuery(networkQueries.devices(household));
  const persons = useQuery(networkQueries.persons(household));
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [revoking, setRevoking] = useState<NetworkPolicyException | null>(null);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [removing, setRemoving] = useState(false);
  // Approvals end on their own: the clock refreshes with new data and exactly when the next one ends.
  const now = useNow((current.data?.policy.policy.exceptions ?? []).map((a) => a.expires_at));

  const deviceLabels = useMemo(
    () => new Map((devices.data?.devices ?? []).map((d) => [d.id, d.label])),
    [devices.data],
  );
  const personLabels = useMemo(
    () => new Map((persons.data?.persons ?? []).map((p) => [p.id, p.display_name])),
    [persons.data],
  );

  if (current.isPending) return null;
  if (current.isError) {
    return (
      <SettingsSection title="Temporary approvals" icon={<Timer />}>
        <SettingsCardBody>
          <p className="text-sm text-muted-foreground">
            Couldn’t load the current policy, so approvals can’t be shown.
          </p>
        </SettingsCardBody>
      </SettingsSection>
    );
  }
  const view = current.data.policy;
  const headRevision = view.revision;
  const approvals = view.policy.exceptions;

  const run = async <T,>(task: () => Promise<T>, describe: (r: T) => string) => {
    setError(null);
    setMessage(null);
    try {
      setMessage(describe(await task()));
    } catch (e) {
      setError(failure(e));
    }
  };

  return (
    <SettingsSection
      title="Temporary approvals"
      icon={<Timer />}
      help="A temporary approval is a time-limited exception saved in the policy. It counts only while the approver’s exact sign-in, binding and grant stay valid, which only the server can check, so “not expired” here does not mean it is usable. Creating, revoking or removing one saves a new revision and none moves a gateway; revoking also takes effect in the server’s approval record at once."
      action={
        <CreateApprovalDialog
          household={household}
          headRevision={headRevision}
          onSaved={setMessage}
        />
      }
    >
      <SettingsCardBody className="space-y-4">
        {approvals.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            No temporary approvals in the current revision (r{headRevision}).
          </p>
        ) : (
          <ul className="divide-y divide-border/50 rounded-lg border border-border/60">
            {approvals.map((a) => {
              const st = stateOf(a, now);
              return (
                <li key={a.id} className="space-y-2 px-4 py-3">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="flex items-center gap-3">
                      {
                        <Checkbox
                          aria-label={`Select approval ${a.id.slice(0, 8)} to remove`}
                          checked={picked.has(a.id)}
                          onCheckedChange={(on) =>
                            setPicked((prev) => {
                              const next = new Set(prev);
                              if (on) next.add(a.id);
                              else next.delete(a.id);
                              return next;
                            })
                          }
                        />
                      }
                      <span className="text-sm font-medium">
                        <ScopeText scope={a.scope} devices={deviceLabels} persons={personLabels} />
                      </span>
                      <span className={`text-sm font-medium ${STATE_TEXT[st].className}`}>
                        {STATE_TEXT[st].label}
                      </span>
                    </div>
                    {st === "unexpired" ? (
                      <Button variant="outline" size="sm" onClick={() => setRevoking(a)}>
                        Revoke
                      </Button>
                    ) : null}
                  </div>
                  <p className="text-[0.8125rem] text-muted-foreground">
                    {a.revoked_at ? (
                      <>
                        Revoked <TimeAgo iso={a.revoked_at} />
                      </>
                    ) : (
                      <>
                        {st === "unexpired" ? "Ends" : "Ended"} <TimeAgo iso={a.expires_at} />
                      </>
                    )}
                    {" / approved "}
                    <TimeAgo iso={a.approved_at} />
                    {" by "}
                    <span className="font-mono">{a.approver.slice(0, 8)}…</span>
                  </p>
                  <RuleLines rules={a.rules} empty="No rules." />
                </li>
              );
            })}
          </ul>
        )}

        {approvals.length > 0 ? (
          <div className="flex flex-wrap items-center justify-between gap-3">
            <p className="max-w-xl text-[0.8125rem] text-muted-foreground">
              Select approvals to remove from the next revision. The server removes only ones that
              can no longer be used and refuses any that still can, so an approval whose sign-in has
              ended can be removed even though it is not expired here. Older revisions keep them for
              inspection.
            </p>
            <Button
              variant="outline"
              size="sm"
              disabled={picked.size === 0 || picked.size > 64}
              onClick={() => setRemoving(true)}
            >
              Remove selected ({picked.size})
            </Button>
          </div>
        ) : null}

        {error ? (
          <p role="alert" className="text-sm text-destructive">
            {error}
          </p>
        ) : null}
        {message ? <Outcome message={message} /> : null}
        <p className="text-xs text-muted-foreground">
          Approvals are saved with revision r{headRevision}.{" "}
          <HelpTip label="About saved approvals">
            Saved is not applied: a gateway uses a revision only after you set it as that gateway’s
            desired revision, and the proxy does not receive policy changes yet. Revoking is
            different: it takes effect in the server’s approval record at once, so the server
            refuses that approval from then on, even if a gateway reads an older revision that still
            lists it. It does not move any gateway’s desired revision or close a connection that is
            already open, and this page cannot show whether traffic enforcement has changed.
          </HelpTip>
        </p>
      </SettingsCardBody>

      <ConfirmDeleteDialog
        open={revoking !== null}
        pending={revokeApproval.isPending}
        title="Revoke this approval?"
        confirmLabel="Revoke"
        onClose={() => setRevoking(null)}
        onConfirm={() => {
          const target = revoking;
          if (!target) return;
          void run(
            () => revokeApproval.mutateAsync({ id: target.id, expectedRevision: headRevision }),
            describeRevoke,
          ).finally(() => setRevoking(null));
        }}
      >
        The approval is revoked in the server’s record straight away: the server refuses it from now
        on, including when a gateway reads an older revision that still lists it. The new revision
        no longer lists it; older revisions keep their copy unchanged. It does not move any
        gateway’s desired revision, does not close a connection that is already open, and cannot be
        undone; create a new approval to allow it again.
      </ConfirmDeleteDialog>
      <ConfirmDeleteDialog
        open={removing}
        pending={detachApprovals.isPending}
        title={`Remove ${picked.size} approval${picked.size === 1 ? "" : "s"}?`}
        confirmLabel="Remove"
        onClose={() => setRemoving(false)}
        onConfirm={() =>
          void run(
            () =>
              detachApprovals.mutateAsync({
                expected_revision: headRevision,
                approval_ids: [...picked],
              }),
            describeDetach,
          ).finally(() => {
            setRemoving(false);
            setPicked(new Set());
          })
        }
      >
        They are removed from the next revision only. Older revisions keep them, so the history
        stays inspectable.
      </ConfirmDeleteDialog>
    </SettingsSection>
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
      <Label htmlFor="approval-kind">It covers</Label>
      <Select value={kind} onValueChange={(v) => setKind((v as typeof kind) ?? "device")}>
        <SelectTrigger id="approval-kind" className="w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="device">A device</SelectItem>
          <SelectItem value="person">A person</SelectItem>
          <SelectItem value="device_action">One kind of traffic on a device</SelectItem>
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
      <Label htmlFor="approval-session">Your current verified sign-in</Label>
      {live.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          You have no current verified sign-in on a personal device in this household. Enrol your
          device and sign in through your identity provider first.{" "}
          <Link
            className="text-primary underline-offset-4 hover:underline"
            to={`/network/enroll/${household}`}
          >
            Open enrollment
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
                {deviceList.find((d) => d.id === s.device_id)?.label ??
                  `device ${s.device_id.slice(0, 8)}…`}
                {" / until "}
                {new Date(s.expires_at).toLocaleString()}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      <p className="text-xs text-muted-foreground">
        The server checks that this is your exact current sign-in. Listing it here proves nothing by
        itself.
      </p>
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
    ? "Choose your current verified sign-in."
    : !scope
      ? "Choose what the approval covers."
      : ruleCount === 0
        ? "Add at least one rule."
        : ruleCount > 128
          ? "At most 128 rules."
          : ruleProblem;
}
