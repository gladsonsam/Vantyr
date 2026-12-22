import { useMemo, useState, type FormEvent } from "react";
import { Plus, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText, isApiError } from "@/api";
import { policyToDraft, usePolicyCurrent, usePolicyMutations } from "@/api/queries/network";
import type { NetworkPolicyVersion, NetworkPolicyView } from "@/api/types/network";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard } from "@/components/common/SectionCard";
import { PageLoading } from "@/features/network/components/PageLoading";
import { ComposerSection } from "./ComposerSection";
import { DeviceAssignments } from "./DeviceAssignments";
import { PersonRules } from "./PersonRules";
import { RuleList } from "./RuleEditor";
import {
  CONFLICT_MESSAGE,
  editorFromDraft,
  emptyEditor,
  issueList,
  newRuleId,
  toDraft,
  validateEditor,
  type EditorIssues,
  type EditorProfile,
  type EditorState,
} from "./policyDraft";
import { droppedText, readError } from "./policyViewLib";

/** Where the form's content came from: the revision it copies and what could not be copied. */
interface Origin {
  state: EditorState;
  revision: number | null;
  dropped: string[];
}

function originFrom(view: NetworkPolicyView): Origin {
  const { draft, dropped } = policyToDraft(view);
  return {
    state: editorFromDraft(draft),
    revision: view.revision,
    dropped: [
      ...dropped.map(droppedText),
      ...(view.policy.default_effect !== "deny" ? ["allowing everything else"] : []),
    ],
  };
}

const emptyOrigin = (timezone: string): Origin => ({
  state: emptyEditor(timezone),
  revision: null,
  dropped: [],
});

/**
 * Device assignments, rules for a person and temporary approvals must be carried by every new revision:
 * leaving them out is a 409, never a quiet removal. So such a policy can't be restarted from empty.
 */
function hasProtectedContent(view: NetworkPolicyView | undefined): boolean {
  const head = view?.policy;
  if (!head) return false;
  return (
    Boolean(head.device_profile_assignments) ||
    Object.keys(head.person_rules ?? {}).length > 0 ||
    head.exceptions.length > 0
  );
}

function publishErrorText(error: unknown): string {
  return isApiError(error) && error.status === 409 ? CONFLICT_MESSAGE : errorText(error);
}

/** Writes a NEW revision, starting from the latest one. Saving assigns it to no gateway. */
export function PolicyComposer({
  household,
  timezone,
  latest,
  onSaved,
  onClose,
}: {
  household: string;
  timezone: string;
  latest: NetworkPolicyVersion | undefined;
  onSaved: (revision: number) => void;
  onClose: () => void;
}) {
  const current = usePolicyCurrent(household);
  const [chosen, setChosen] = useState<{ origin: Origin; key: number } | null>(null);
  const view = current.data?.policy;
  const restart = (origin: Origin) => setChosen((c) => ({ origin, key: (c?.key ?? 0) + 1 }));

  if (!chosen && latest && current.isPending) return <PageLoading />;
  if (!chosen && latest && !view) {
    return (
      <ActionNotice
        title="Couldn’t load the latest revision"
        action={
          <>
            <RetryButton pending={current.isFetching} onClick={() => void current.refetch()} />
            <Button variant="ghost" size="sm" onClick={() => restart(emptyOrigin(timezone))}>
              Start empty
            </Button>
            <Button variant="ghost" size="sm" onClick={onClose}>
              Cancel
            </Button>
          </>
        }
      >
        {readError(current.error)}
      </ActionNotice>
    );
  }
  return (
    <ComposerForm
      key={chosen?.key ?? 0}
      household={household}
      origin={chosen?.origin ?? (view && latest ? originFrom(view) : emptyOrigin(timezone))}
      latest={latest}
      current={view}
      onRestart={(from) => restart(from ? originFrom(from) : emptyOrigin(timezone))}
      onSaved={onSaved}
      onClose={onClose}
    />
  );
}

function ComposerForm({
  household,
  origin: initialOrigin,
  latest,
  current,
  onRestart,
  onSaved,
  onClose,
}: {
  household: string;
  origin: Origin;
  latest: NetworkPolicyVersion | undefined;
  current: NetworkPolicyView | undefined;
  /** Throws this draft away and starts from a revision, or from nothing. */
  onRestart: (from: NetworkPolicyView | null) => void;
  onSaved: (revision: number) => void;
  onClose: () => void;
}) {
  const { publish } = usePolicyMutations(household);
  // Fixed when the form opens: a refetch must not swap the draft under the person writing it.
  const [origin] = useState(initialOrigin);
  const [state, setState] = useState(origin.state);
  const [tried, setTried] = useState(false);
  const issues = useMemo(() => validateEditor(state), [state]);
  const isProtected = hasProtectedContent(current);
  const problems = issueList(issues);
  const mustRestart = isProtected && origin.revision === null;

  const save = async (event: FormEvent) => {
    event.preventDefault();
    setTried(true);
    if (problems.length > 0 || mustRestart) return;
    try {
      const saved = await publish.mutateAsync(toDraft(state, origin.revision ?? latest?.revision));
      onSaved(saved.revision);
    } catch {
      // Shown from the mutation's own error below the form.
    }
  };

  return (
    <form onSubmit={(event) => void save(event)}>
      <SectionCard
        rows
        title="New revision"
        action={
          <StartActions
            from={origin.revision}
            current={current}
            canStartEmpty={!isProtected}
            onRestart={onRestart}
          />
        }
      >
        {origin.dropped.length > 0 ? (
          <p role="status" className="px-5 py-3 text-sm font-medium text-warning">
            This revision leaves out {origin.dropped.join(", ")}.
          </p>
        ) : null}
        <ComposerSection title="Blocked for everyone">
          <RuleList
            rules={state.baseline}
            denyOnly
            prefix="base"
            errors={issues.rules}
            onChange={(baseline) => setState((s) => ({ ...s, baseline }))}
          />
        </ComposerSection>
        <DeviceProfiles
          profiles={state.profiles}
          issues={issues}
          onChange={(profiles) => setState((s) => ({ ...s, profiles }))}
        />
        <DeviceAssignments
          household={household}
          assignments={state.assignments}
          profiles={state.profiles}
          locked={Boolean(current?.policy.device_profile_assignments)}
          onChange={(assignments) => setState((s) => ({ ...s, assignments }))}
        />
        <PersonRules
          household={household}
          people={state.personRules}
          errors={issues.persons}
          ruleErrors={issues.rules}
          onChange={(personRules) => setState((s) => ({ ...s, personRules }))}
        />
        <PolicySettings
          state={state}
          issues={issues.settings}
          onChange={(patch) => setState((s) => ({ ...s, ...patch }))}
        />
        <div className="space-y-3 px-5 py-4">
          {tried ? <Problems problems={problems} /> : null}
          {mustRestart ? (
            <p role="alert" className="text-sm font-medium text-destructive">
              Start from the latest revision. It has rules a new one must keep.
            </p>
          ) : null}
          {publish.isError ? (
            <p role="alert" className="text-sm font-medium text-destructive">
              {publishErrorText(publish.error)}
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button type="button" variant="ghost" disabled={publish.isPending} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={publish.isPending || mustRestart}>
              {publish.isPending ? <Spinner /> : null} Save revision
            </Button>
          </div>
        </div>
      </SectionCard>
    </form>
  );
}

function StartActions({
  from,
  current,
  canStartEmpty,
  onRestart,
}: {
  from: number | null;
  current: NetworkPolicyView | undefined;
  canStartEmpty: boolean;
  onRestart: (from: NetworkPolicyView | null) => void;
}) {
  return (
    <>
      {current && current.revision !== from ? (
        <Button type="button" variant="outline" size="sm" onClick={() => onRestart(current)}>
          Start from revision {current.revision}
        </Button>
      ) : null}
      {from !== null && canStartEmpty ? (
        <Button type="button" variant="outline" size="sm" onClick={() => onRestart(null)}>
          Start empty
        </Button>
      ) : null}
    </>
  );
}

function Problems({ problems }: { problems: string[] }) {
  if (problems.length === 0) return null;
  const more = problems.length - 4;
  return (
    <ul className="space-y-0.5 text-sm text-destructive" role="alert">
      {[...new Set(problems.slice(0, 4))].map((p) => (
        <li key={p}>{p}</li>
      ))}
      {more > 0 ? <li>And {more} more</li> : null}
    </ul>
  );
}

function DeviceProfiles({
  profiles,
  issues,
  onChange,
}: {
  profiles: EditorProfile[];
  issues: EditorIssues;
  onChange: (profiles: EditorProfile[]) => void;
}) {
  const update = (index: number, patch: Partial<EditorProfile>) =>
    onChange(profiles.map((p, i) => (i === index ? { ...p, ...patch } : p)));
  return (
    <ComposerSection
      title="Device profiles"
      help="A named set of rules you can give to several devices. Anything a profile doesn’t allow is blocked."
    >
      {profiles.map((profile, i) => (
        <div key={profile.key} className="space-y-3 border-b border-border/50 pb-4">
          <div className="flex items-center gap-2">
            <Input
              aria-label="Profile name"
              placeholder="kids-tablets"
              className="max-w-64"
              autoComplete="off"
              spellCheck={false}
              aria-invalid={issues.profiles[profile.key] ? true : undefined}
              value={profile.profileId}
              onChange={(e) => update(i, { profileId: e.target.value.trim() })}
            />
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label="Remove profile"
              onClick={() => onChange(profiles.filter((_, j) => j !== i))}
            >
              <X />
            </Button>
          </div>
          {issues.profiles[profile.key] && profile.profileId !== "" ? (
            <p role="alert" className="text-xs font-medium text-destructive">
              {issues.profiles[profile.key]}
            </p>
          ) : null}
          <RuleList
            rules={profile.rules}
            denyOnly={false}
            prefix="dev"
            errors={issues.rules}
            onChange={(rules) => update(i, { rules })}
          />
        </div>
      ))}
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={() =>
          onChange([...profiles, { key: newRuleId("profile"), profileId: "", rules: [] }])
        }
      >
        <Plus /> Add profile
      </Button>
    </ComposerSection>
  );
}

function PolicySettings({
  state,
  issues,
  onChange,
}: {
  state: EditorState;
  issues: EditorIssues["settings"];
  onChange: (patch: Partial<EditorState>) => void;
}) {
  return (
    <ComposerSection title="Settings">
      <div className="flex flex-wrap items-start gap-x-8 gap-y-4">
        <label className="space-y-1.5 text-sm font-medium">
          Timezone
          <Input
            className="w-56"
            autoComplete="off"
            spellCheck={false}
            aria-invalid={issues.timezone ? true : undefined}
            value={state.timezone}
            onChange={(e) => onChange({ timezone: e.target.value.trim() })}
          />
          <FieldError message={issues.timezone} />
        </label>
        <NumberField
          label="Keep working offline for"
          unit="minutes"
          value={state.staleAfterMinutes}
          error={issues.stale}
          onChange={(staleAfterMinutes) => onChange({ staleAfterMinutes })}
        />
        <NumberField
          label="Keep activity for"
          unit="days"
          value={state.eventRetentionDays}
          error={issues.retention}
          onChange={(eventRetentionDays) => onChange({ eventRetentionDays })}
        />
      </div>
    </ComposerSection>
  );
}

function FieldError({ message }: { message?: string }) {
  if (!message) return null;
  return (
    <p role="alert" className="text-xs font-medium text-destructive">
      {message}
    </p>
  );
}

function NumberField({
  label,
  value,
  unit,
  error,
  onChange,
}: {
  label: string;
  value: number;
  unit: string;
  error?: string;
  onChange: (n: number) => void;
}) {
  return (
    <label className="space-y-1.5 text-sm font-medium">
      {label}
      <div className="flex items-center gap-2">
        <Input
          type="number"
          min={1}
          className="w-28"
          aria-invalid={error ? true : undefined}
          value={Number.isFinite(value) ? value : ""}
          onChange={(e) => onChange(e.target.value === "" ? Number.NaN : Number(e.target.value))}
        />
        <span className="text-sm font-normal text-muted-foreground">{unit}</span>
      </div>
      <FieldError message={error} />
    </label>
  );
}
