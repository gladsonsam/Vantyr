import type { ReactNode } from "react";
import type {
  NetworkDeviceProfileAssignments,
  NetworkPolicyDiff,
  NetworkPolicyEffect,
  NetworkPolicyException,
  NetworkPolicyRule,
  NetworkPolicyRuleChange,
  NetworkPolicySettingChange,
  NetworkPolicyView,
} from "@/api/types/network";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn } from "@/lib/utils";
import { approvalScopeText, formatSeconds, matcherText, plural, scopeLabel } from "./policyViewLib";
import type { HouseholdNames } from "@/features/network/components/useHouseholdNames";

// ── Wording ─────────────────────────────────────────────────────────────────

const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const hhmm = (minute: number) =>
  `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(minute % 60).padStart(2, "0")}`;

function scheduleText(schedule: NetworkPolicyRule["schedule"]): string | null {
  if (!schedule) return null;
  const days =
    schedule.weekdays.length === 7
      ? "Every day"
      : schedule.weekdays.map((d) => DAYS[d] ?? `day ${d}`).join(", ");
  return `${days}, ${hhmm(schedule.start_minute)}–${hhmm(schedule.end_minute)}`;
}

const effectText = (e: NetworkPolicyEffect) => (e === "allow" ? "Allow" : "Block");
const effectColor = (e: NetworkPolicyEffect) =>
  e === "allow" ? "text-success" : "text-destructive";

// ── Shared bits ─────────────────────────────────────────────────────────────

/** One rule: what it does, what it matches, then when and why in quiet text. */
function RuleText({ rule }: { rule: NetworkPolicyRule }) {
  const schedule = scheduleText(rule.schedule);
  return (
    <span className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3 gap-y-0.5 text-sm">
      <span className={cn("w-11 shrink-0 font-medium", effectColor(rule.effect))}>
        {effectText(rule.effect)}
      </span>
      <span className="min-w-0 break-words">{matcherText(rule.matcher)}</span>
      {schedule ? (
        <span className="text-muted-foreground tabular-nums" title={rule.schedule?.timezone}>
          {schedule}
        </span>
      ) : null}
      {rule.reason ? (
        <span className="min-w-0 break-words text-muted-foreground sm:ml-auto">{rule.reason}</span>
      ) : null}
    </span>
  );
}

function RuleLines({ rules }: { rules: NetworkPolicyRule[] }) {
  if (rules.length === 0) return <p className="text-sm text-muted-foreground">No rules.</p>;
  return (
    <ul className="divide-y divide-border/50">
      {rules.map((rule) => (
        <li key={rule.id} className="flex py-2">
          <RuleText rule={rule} />
        </li>
      ))}
    </ul>
  );
}

function Part({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="space-y-1">
      <h4 className="text-sm font-medium">{title}</h4>
      {children}
    </div>
  );
}

// ── A stored revision, read-only ────────────────────────────────────────────

const byName = <T,>([a]: [string, T], [b]: [string, T]) => a.localeCompare(b);

/** What one stored revision says. Parts that hold nothing are left out. */
export function PolicyBodyView({
  view,
  names,
}: {
  view: NetworkPolicyView;
  names: HouseholdNames;
}) {
  const body = view.policy;
  return (
    <div className="space-y-6">
      {body.baseline.length > 0 ? (
        <Part title="Everyone">
          <RuleLines rules={body.baseline} />
        </Part>
      ) : null}
      {Object.entries(body.device_profiles)
        .sort(byName)
        .map(([name, rules]) => (
          <Part key={name} title={name}>
            <RuleLines rules={rules} />
          </Part>
        ))}
      {Object.entries(body.person_rules).map(([personId, rules]) => (
        <Part key={personId} title={names.person(personId)}>
          <RuleLines rules={rules} />
        </Part>
      ))}
      <AssignmentsReadout assignments={body.device_profile_assignments ?? null} names={names} />
      <ApprovalsReadout approvals={body.exceptions ?? []} names={names} />
      <Part title="Settings">
        <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5 pt-1 text-sm">
          <dt className="text-muted-foreground">Everything else</dt>
          <dd>{body.default_effect === "allow" ? "Allowed" : "Blocked"}</dd>
          <dt className="text-muted-foreground">Timezone</dt>
          <dd>{body.timezone}</dd>
          <dt className="text-muted-foreground">Keep working offline for</dt>
          <dd>{formatSeconds(body.stale_after_secs)}</dd>
          <dt className="text-muted-foreground">Keep activity for</dt>
          <dd>{formatSeconds(body.event_retention_secs)}</dd>
        </dl>
      </Part>
    </div>
  );
}

function ApprovalsReadout({
  approvals,
  names,
}: {
  approvals: NetworkPolicyException[];
  names: HouseholdNames;
}) {
  if (approvals.length === 0) return null;
  return (
    <div className="space-y-3">
      <h4 className="text-sm font-medium">Temporary approvals</h4>
      {approvals.map((approval) => (
        <div key={approval.id}>
          <div className="flex flex-wrap items-baseline justify-between gap-x-4 text-sm">
            <span>{approvalScopeText(approval.scope, names)}</span>
            <span className="text-muted-foreground">
              {approval.revoked_at ? (
                <>
                  Revoked <TimeAgo iso={approval.revoked_at} />
                </>
              ) : (
                <>
                  Until <TimeAgo iso={approval.expires_at} />
                </>
              )}
            </span>
          </div>
          <RuleLines rules={approval.rules} />
        </div>
      ))}
    </div>
  );
}

function AssignmentsReadout({
  assignments,
  names,
}: {
  assignments: NetworkDeviceProfileAssignments | null;
  names: HouseholdNames;
}) {
  if (!assignments) return null;
  const rows = Object.entries(assignments.by_device)
    .map(([id, profile]) => ({ id, device: names.device(id), profile }))
    .sort((a, b) => a.device.localeCompare(b.device));
  return (
    <Part title="Devices">
      <dl className="divide-y divide-border/50 text-sm">
        {rows.map(({ id, device, profile }) => (
          <div key={id} className="flex justify-between gap-4 py-2">
            <dt className="min-w-0 truncate">{device}</dt>
            <dd className="text-muted-foreground">{profile}</dd>
          </div>
        ))}
        <div className="flex justify-between gap-4 py-2">
          <dt>All other devices</dt>
          <dd className="text-muted-foreground">{assignments.fallback_profile}</dd>
        </div>
      </dl>
    </Part>
  );
}

// ── What changed between two revisions ──────────────────────────────────────

const SETTING_LABEL: Record<string, string> = {
  device_profile_assignments: "Devices",
  default_effect: "Everything else",
  timezone: "Timezone",
  stale_after_secs: "Keep working offline for",
  event_retention_secs: "Keep activity for",
  device_profile_ids: "Device profiles",
  person_rules: "Rules for a person",
  exceptions: "Temporary approvals",
};

const asNames = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : []);

function plainValue(field: string, v: unknown): string {
  if (v === null || v === undefined) return "None";
  if (typeof v === "number" && (field === "stale_after_secs" || field === "event_retention_secs")) {
    return formatSeconds(v);
  }
  if (field === "default_effect") return v === "allow" ? "Allowed" : "Blocked";
  if (typeof v === "string") return v;
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  if (Array.isArray(v)) return String(v.length);
  return String(Object.keys(v as object).length);
}

/** The wire value read defensively: anything that is not exactly the documented shape is "unknown". */
function readAssignments(v: unknown): NetworkDeviceProfileAssignments | null | undefined {
  if (v === null || v === undefined) return null;
  if (typeof v !== "object") return undefined;
  const o = v as { by_device?: unknown; fallback_profile?: unknown };
  if (typeof o.fallback_profile !== "string" || typeof o.by_device !== "object" || !o.by_device) {
    return undefined;
  }
  const entries = Object.entries(o.by_device as Record<string, unknown>);
  if (!entries.every(([, name]) => typeof name === "string")) return undefined;
  return {
    by_device: Object.fromEntries(entries) as Record<string, string>,
    fallback_profile: o.fallback_profile,
  };
}

const SHOWN_ASSIGNMENT_CHANGES = 12;

function ChangeRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <li className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-0.5 py-2 text-sm">
      <span className="min-w-0 truncate">{label}</span>
      <span className="min-w-0 break-words text-muted-foreground">{children}</span>
    </li>
  );
}

/** Which devices moved to another profile, one line each. */
function AssignmentChanges({
  change,
  names,
}: {
  change: NetworkPolicySettingChange;
  names: HouseholdNames;
}) {
  const label = SETTING_LABEL.device_profile_assignments;
  const before = readAssignments(change.before);
  const after = readAssignments(change.after);
  if (before === undefined || after === undefined)
    return <ChangeRow label={label}>Changed</ChangeRow>;
  if (after === null) return <ChangeRow label={label}>No longer assigned here</ChangeRow>;

  const was = before?.by_device ?? {};
  const now = after.by_device;
  const moved = [...new Set([...Object.keys(was), ...Object.keys(now)])]
    .filter((id) => was[id] !== now[id])
    .sort();
  const shown = moved.slice(0, SHOWN_ASSIGNMENT_CHANGES);
  const other = "Other devices";
  return (
    <>
      {before?.fallback_profile !== after.fallback_profile ? (
        <ChangeRow label="All other devices">
          {before ? `${before.fallback_profile} → ` : ""}
          {after.fallback_profile}
        </ChangeRow>
      ) : null}
      {shown.map((id) => (
        <ChangeRow key={id} label={names.device(id)}>
          {was[id] ?? other} → {now[id] ?? other}
        </ChangeRow>
      ))}
      {moved.length > shown.length ? (
        <ChangeRow label={`${moved.length - shown.length} more devices`}>Changed</ChangeRow>
      ) : null}
    </>
  );
}

function ProfileListChange({ change }: { change: NetworkPolicySettingChange }) {
  const before = asNames(change.before);
  const after = asNames(change.after);
  const beforeNames = new Set(before);
  const afterNames = new Set(after);
  const added = after.filter((n) => !beforeNames.has(n));
  const removed = before.filter((n) => !afterNames.has(n));
  return (
    <ChangeRow label={SETTING_LABEL.device_profile_ids}>
      {added.length > 0 ? <span className="text-success">Added {added.join(", ")} </span> : null}
      {removed.length > 0 ? (
        <span className="text-destructive">Removed {removed.join(", ")}</span>
      ) : null}
      {added.length === 0 && removed.length === 0 ? "Changed" : null}
    </ChangeRow>
  );
}

function SettingLine({
  change,
  names,
}: {
  change: NetworkPolicySettingChange;
  names: HouseholdNames;
}) {
  if (change.field === "device_profile_assignments")
    return <AssignmentChanges change={change} names={names} />;
  if (change.field === "device_profile_ids") return <ProfileListChange change={change} />;
  return (
    <ChangeRow label={SETTING_LABEL[change.field] ?? change.field}>
      {plainValue(change.field, change.before)} → {plainValue(change.field, change.after)}
    </ChangeRow>
  );
}

const CHANGE_TEXT: Record<NetworkPolicyRuleChange["change"], { label: string; tone: string }> = {
  added: { label: "Added", tone: "text-success" },
  removed: { label: "Removed", tone: "text-destructive" },
  changed: { label: "Changed", tone: "text-warning" },
};

function RuleChangeLine({ change }: { change: NetworkPolicyRuleChange }) {
  const { label, tone } = CHANGE_TEXT[change.change];
  const { before, after } = change;
  return (
    <li className="flex items-baseline gap-3 py-2 text-sm">
      <span className={cn("w-16 shrink-0 font-medium", tone)}>{label}</span>
      <span className="min-w-0 flex-1 space-y-1">
        {before ? (
          <span className={cn("flex", after && "line-through opacity-60")}>
            {after ? <span className="sr-only">Before: </span> : null}
            <RuleText rule={before} />
          </span>
        ) : null}
        {after ? (
          <span className="flex">
            {before ? <span className="sr-only">Now: </span> : null}
            <RuleText rule={after} />
          </span>
        ) : null}
      </span>
    </li>
  );
}

/** The changes between two stored revisions, grouped by who they affect. */
export function PolicyDiffView({
  diff,
  names,
}: {
  diff: NetworkPolicyDiff;
  names: HouseholdNames;
}) {
  if (!diff.content_changed) {
    return (
      <p className="text-sm text-muted-foreground">
        Revisions {diff.from.revision} and {diff.to.revision} are the same.
      </p>
    );
  }
  const groups = new Map<string, NetworkPolicyRuleChange[]>();
  for (const change of diff.rules) {
    const list = groups.get(change.scope) ?? [];
    list.push(change);
    groups.set(change.scope, list);
  }
  return (
    <div className="space-y-5">
      {[...groups.entries()].map(([scope, changes]) => (
        <Part key={scope} title={scopeLabel(scope, names)}>
          <ul className="divide-y divide-border/50">
            {changes.map((change) => (
              <RuleChangeLine key={`${change.id}-${change.change}`} change={change} />
            ))}
          </ul>
        </Part>
      ))}
      {diff.settings.length > 0 ? (
        <Part title="Settings">
          <ul className="divide-y divide-border/50">
            {diff.settings.map((change) => (
              <SettingLine key={change.field} change={change} names={names} />
            ))}
          </ul>
        </Part>
      ) : null}
      {diff.truncated || diff.omitted_changes > 0 ? (
        <p role="status" className="text-sm text-warning">
          {plural(diff.omitted_changes, "more change")} not shown.
        </p>
      ) : null}
    </div>
  );
}
