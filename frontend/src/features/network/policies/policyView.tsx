import type {
  NetworkPolicyException,
  NetworkDeviceProfileAssignments,
  NetworkPolicyDiff,
  NetworkPolicyEffect,
  NetworkPolicyRule,
  NetworkPolicyRuleChange,
  NetworkPolicySettingChange,
  NetworkPolicyView,
} from "@/api/types/network";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { shortHash } from "./policyDraft";
import { policyToDraft } from "@/api/queries/network";
import { droppedText, formatSeconds, plural, scopeLabel } from "./policyViewLib";

// ── Wording ─────────────────────────────────────────────────────────────────

const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const hhmm = (minute: number) =>
  `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(minute % 60).padStart(2, "0")}`;

function matcherText(matcher: NetworkPolicyRule["matcher"]): string {
  if (matcher === "any") return "Everything";
  if ("domain_suffix" in matcher) return `${matcher.domain_suffix} and subdomains`;
  if ("host_exact" in matcher) return `${matcher.host_exact} (exact host)`;
  if ("category" in matcher) return `Category: ${matcher.category}`;
  if ("http_path_exact" in matcher) {
    return `${matcher.http_path_exact.host}${matcher.http_path_exact.path} (this page only, web requests)`;
  }
  if ("http_path_prefix" in matcher) {
    return `${matcher.http_path_prefix.host}${matcher.http_path_prefix.path} and below (web requests)`;
  }
  return "Unknown match";
}

function scheduleText(schedule: NetworkPolicyRule["schedule"]): string | null {
  if (!schedule) return null;
  const days =
    schedule.weekdays.length === 7
      ? "every day"
      : schedule.weekdays.map((d) => DAYS[d] ?? `day ${d}`).join(", ");
  return `${days}, ${hhmm(schedule.start_minute)}–${hhmm(schedule.end_minute)} (${schedule.timezone})`;
}

const effectText = (e: NetworkPolicyEffect) => (e === "allow" ? "Allow" : "Block");
const effectColor = (e: NetworkPolicyEffect) =>
  e === "allow" ? "text-success" : "text-destructive";
const effectDot = (e: NetworkPolicyEffect) => (e === "allow" ? "bg-success" : "bg-destructive");

// ── Shared bits ─────────────────────────────────────────────────────────────

function Dot({ className }: { className: string }) {
  return <span className={`mt-2 size-1.5 shrink-0 rounded-full ${className}`} aria-hidden="true" />;
}

/** One rule: coloured action, what it matches, and any schedule or reason. */
function RuleText({ rule }: { rule: NetworkPolicyRule }) {
  const schedule = scheduleText(rule.schedule);
  return (
    <span className="min-w-0 break-words">
      <span className={`font-medium ${effectColor(rule.effect)}`}>{effectText(rule.effect)}</span>{" "}
      <span className="font-mono text-[0.8125rem]">{matcherText(rule.matcher)}</span>
      {schedule ? <span className="text-muted-foreground"> / {schedule}</span> : null}
      {rule.reason ? <span className="text-muted-foreground"> / {rule.reason}</span> : null}
    </span>
  );
}

export function RuleLines({ rules, empty }: { rules: NetworkPolicyRule[]; empty: string }) {
  if (rules.length === 0) return <p className="text-sm text-muted-foreground">{empty}</p>;
  return (
    <ul className="space-y-1.5 text-sm">
      {rules.map((rule) => (
        <li key={rule.id} className="flex items-start gap-3">
          <Dot className={effectDot(rule.effect)} />
          <RuleText rule={rule} />
        </li>
      ))}
    </ul>
  );
}

// ── A stored revision, read-only ────────────────────────────────────────────

/** Metadata and body of one stored revision. A saved proposal, not evidence of anything applied. */
export function PolicyBodyView({ view }: { view: NetworkPolicyView }) {
  const body = view.policy;
  const { dropped } = policyToDraft(view);
  // Category and match-everything rules are shown below; person rules and exceptions only as counts.
  const present = dropped.filter(
    (d) =>
      d.kind === "person_rules" ||
      d.kind === "exceptions" ||
      d.kind === "category_matchers" ||
      d.kind === "any_matchers",
  );
  const profiles = Object.entries(body.device_profiles).sort(([a], [b]) => a.localeCompare(b));
  return (
    <div className="space-y-6">
      <div className="space-y-1 text-[0.8125rem] text-muted-foreground">
        <div>
          Saved <TimeAgo iso={view.published_at} /> by {view.published_by ?? "unknown author"}
          {view.rolled_back_from_revision !== null
            ? ` / rolled back from r${view.rolled_back_from_revision}`
            : ""}
        </div>
        <div>
          Content hash{" "}
          <span className="font-mono" title={view.body_sha256}>
            {shortHash(view.body_sha256)}
          </span>{" "}
          (content integrity only; it says nothing about what any gateway applied)
        </div>
      </div>

      <div className="space-y-2">
        <h4 className="text-sm font-medium">Household baseline</h4>
        <RuleLines rules={body.baseline} empty="No baseline rules." />
      </div>

      <div className="space-y-3">
        <h4 className="text-sm font-medium">Device profiles</h4>
        {profiles.length === 0 ? (
          <p className="text-sm text-muted-foreground">No device profiles.</p>
        ) : (
          profiles.map(([name, rules]) => (
            <div key={name} className="space-y-2 rounded-xl border border-border/70 px-4 py-3">
              <div className="text-sm font-medium">{name}</div>
              <RuleLines rules={rules} empty="No rules." />
            </div>
          ))
        )}
      </div>

      <PersonRulesReadout rules={body.person_rules} />

      <AssignmentsReadout assignments={body.device_profile_assignments ?? null} />

      <ExceptionsReadout exceptions={body.exceptions ?? []} />

      <div className="space-y-1.5">
        <h4 className="text-sm font-medium">Settings</h4>
        <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1 text-sm">
          <dt className="text-muted-foreground">Household default</dt>
          <dd>{body.default_effect === "allow" ? "Allow" : "Block"}</dd>
          <dt className="text-muted-foreground">Timezone</dt>
          <dd>{body.timezone}</dd>
          <dt className="text-muted-foreground">Keep last policy for</dt>
          <dd>{formatSeconds(body.stale_after_secs)} if the server is unreachable</dd>
          <dt className="text-muted-foreground">Keep events for</dt>
          <dd>{formatSeconds(body.event_retention_secs)}</dd>
        </dl>
      </div>

      {present.length > 0 ? (
        <p className="text-[0.8125rem] text-muted-foreground">
          Also stored in this revision, not editable in the composer yet:{" "}
          {present.map(droppedText).join(", ")}.
        </p>
      ) : null}
    </div>
  );
}

/** Permanent per-person rules in this revision. They apply only while that person is verified on a device. */
function PersonRulesReadout({ rules }: { rules: Record<string, NetworkPolicyRule[]> }) {
  const people = Object.entries(rules).sort(([a], [b]) => a.localeCompare(b));
  if (people.length === 0) return null;
  return (
    <div className="space-y-3">
      <h4 className="text-sm font-medium">Rules for a person</h4>
      {people.map(([personId, list]) => (
        <div key={personId} className="space-y-2 rounded-xl border border-border/70 px-4 py-3">
          <div className="font-mono text-[0.8125rem] text-muted-foreground">
            Person {personId.slice(0, 8)}…
          </div>
          <RuleLines rules={list} empty="No rules." />
        </div>
      ))}
    </div>
  );
}

/**
 * The temporary approvals as stored in this revision. A historical snapshot: the approver, times and
 * rules as saved, not whether the server would still count the approval today.
 */
function exceptionScopeText(scope: NetworkPolicyException["scope"]): string {
  if ("device" in scope) return `Device ${scope.device}`;
  if ("person" in scope) return `Person ${scope.person}`;
  return `${scope.device_action.action} on device ${scope.device_action.device_id}`;
}

function ExceptionsReadout({ exceptions }: { exceptions: NetworkPolicyException[] }) {
  if (exceptions.length === 0) return null;
  return (
    <div className="space-y-3">
      <h4 className="text-sm font-medium">Temporary approvals stored here</h4>
      <p className="text-[0.8125rem] text-muted-foreground">
        As saved in this revision. This is a snapshot, not whether the server still counts an
        approval now.
      </p>
      {exceptions.map((e) => (
        <div key={e.id} className="space-y-2 rounded-xl border border-border/70 px-4 py-3">
          <div className="font-mono text-[0.8125rem] text-muted-foreground break-all">{e.id}</div>
          <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1 text-sm">
            <dt className="text-muted-foreground">Applies to</dt>
            <dd className="font-mono break-all">{exceptionScopeText(e.scope)}</dd>
            <dt className="text-muted-foreground">Approved by</dt>
            <dd className="font-mono break-all">{e.approver}</dd>
            <dt className="text-muted-foreground">Approved</dt>
            <dd>{e.approved_at}</dd>
            <dt className="text-muted-foreground">Expires</dt>
            <dd>{e.expires_at}</dd>
            <dt className="text-muted-foreground">Revoked</dt>
            <dd>{e.revoked_at ?? "Not revoked in this snapshot"}</dd>
          </dl>
          <RuleLines rules={e.rules} empty="No rules." />
        </div>
      ))}
    </div>
  );
}

/** Which device uses which profile in this revision, or that none is managed. Saved, not applied. */
function AssignmentsReadout({
  assignments,
}: {
  assignments: NetworkDeviceProfileAssignments | null;
}) {
  if (!assignments) {
    return (
      <div className="space-y-1.5">
        <h4 className="text-sm font-medium">Devices and profiles</h4>
        <p className="text-sm text-muted-foreground">
          Not managed in this revision: profiles are not attached to devices here.
        </p>
      </div>
    );
  }
  const rows = Object.entries(assignments.by_device).sort(([, a], [, b]) => a.localeCompare(b));
  return (
    <div className="space-y-1.5">
      <h4 className="text-sm font-medium">Devices and profiles</h4>
      <p className="text-sm text-muted-foreground">
        {rows.length} {rows.length === 1 ? "device is" : "devices are"} assigned. Everything else
        uses “{assignments.fallback_profile}”. Saved, not applied.
      </p>
      {rows.length > 0 ? (
        <ul className="divide-y divide-border/50 rounded-lg border border-border/60">
          {rows.map(([device, name]) => (
            <li key={device} className="flex justify-between gap-3 px-4 py-2 text-sm">
              <span className="font-mono text-[0.8125rem] text-muted-foreground">
                {device.slice(0, 8)}…
              </span>
              <span>{name}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

// ── A semantic diff ─────────────────────────────────────────────────────────

function Count({ label, value, dot }: { label: string; value: number; dot: string }) {
  return (
    <div className="flex items-center gap-2 text-sm">
      <span className={`size-1.5 rounded-full ${dot}`} aria-hidden="true" />
      <span className="font-medium tabular-nums">{value}</span>
      <span className="text-muted-foreground">{label}</span>
    </div>
  );
}

const asNames = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : []);

function plainValue(field: string, v: unknown): string {
  if (v === null || v === undefined) return "none";
  if (typeof v === "number" && (field === "stale_after_secs" || field === "event_retention_secs")) {
    return formatSeconds(v);
  }
  if (typeof v === "string") return v;
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  const json = JSON.stringify(v);
  return json.length > 120 ? `${json.slice(0, 117)}…` : json;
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
const shortDevice = (id: string) => `${id.slice(0, 8)}…`;

/**
 * A change to which device uses which profile. Ids and names are shown as text only; nothing here says who
 * owns a device or is a rule.
 */
function AssignmentsLine({ change }: { change: NetworkPolicySettingChange }) {
  const before = readAssignments(change.before);
  const after = readAssignments(change.after);
  const label = SETTING_LABEL.device_profile_assignments;
  const row = (content: React.ReactNode) => (
    <li className="flex items-start gap-3 text-sm">
      <Dot className="bg-warning" />
      <span className="min-w-0 break-words">
        <span className="font-medium">{label}</span>
        {content}
      </span>
    </li>
  );
  if (before === undefined || after === undefined) {
    return row(<span className="text-muted-foreground"> / changed (details not readable)</span>);
  }
  if (before === null && after === null)
    return row(<span className="text-muted-foreground"> / unchanged</span>);
  if (before === null && after !== null) {
    return row(
      <span className="text-muted-foreground">
        {" "}
        / now managed: {Object.keys(after.by_device).length} assigned, everything else uses “
        {after.fallback_profile}”
      </span>,
    );
  }
  if (before !== null && after === null) {
    return row(<span className="text-muted-foreground"> / no longer managed</span>);
  }
  const b = before!.by_device;
  const a = after!.by_device;
  const ids = [...new Set([...Object.keys(b), ...Object.keys(a)])].sort();
  const moves = ids
    .filter((id) => b[id] !== a[id])
    .map((id) => ({
      id,
      from: b[id] ?? null,
      to: a[id] ?? null,
    }));
  const shown = moves.slice(0, SHOWN_ASSIGNMENT_CHANGES);
  return row(
    <>
      {before!.fallback_profile !== after!.fallback_profile ? (
        <span className="text-muted-foreground">
          {" "}
          / fallback “{before!.fallback_profile}” → “{after!.fallback_profile}”
        </span>
      ) : null}
      {shown.map((m) => (
        <span key={m.id} className="block pl-3 text-[0.8125rem] text-muted-foreground">
          <span className="font-mono">{shortDevice(m.id)}</span>{" "}
          {m.from === null
            ? `assigned to “${m.to}”`
            : m.to === null
              ? `no longer assigned (was “${m.from}”)`
              : `“${m.from}” → “${m.to}”`}
        </span>
      ))}
      {moves.length > shown.length ? (
        <span className="block pl-3 text-[0.8125rem] text-muted-foreground">
          and {moves.length - shown.length} more
        </span>
      ) : null}
    </>,
  );
}

const SETTING_LABEL: Record<string, string> = {
  device_profile_assignments: "Device assignments",
  default_effect: "Household default",
  timezone: "Timezone",
  stale_after_secs: "Keep last policy for",
  event_retention_secs: "Keep events for",
  device_profile_ids: "Device profiles",
  person_rules: "Person rules",
  exceptions: "Exceptions",
};

function SettingLine({ change }: { change: NetworkPolicySettingChange }) {
  if (change.field === "device_profile_assignments") return <AssignmentsLine change={change} />;
  const label = SETTING_LABEL[change.field] ?? change.field;
  if (change.field === "device_profile_ids") {
    const before = asNames(change.before);
    const after = asNames(change.after);
    const beforeNames = new Set(before);
    const afterNames = new Set(after);
    const added = after.filter((n) => !beforeNames.has(n));
    const removed = before.filter((n) => !afterNames.has(n));
    return (
      <li className="flex items-start gap-3 text-sm">
        <Dot className="bg-warning" />
        <span>
          <span className="font-medium">{label}</span>
          {added.length > 0 ? (
            <span className="text-success"> / added {added.join(", ")}</span>
          ) : null}
          {removed.length > 0 ? (
            <span className="text-destructive"> / removed {removed.join(", ")}</span>
          ) : null}
          {added.length === 0 && removed.length === 0 ? (
            <span className="text-muted-foreground"> / changed</span>
          ) : null}
        </span>
      </li>
    );
  }
  return (
    <li className="flex items-start gap-3 text-sm">
      <Dot className="bg-warning" />
      <span className="min-w-0 break-words">
        <span className="font-medium">{label}</span>{" "}
        <span className="text-muted-foreground">{plainValue(change.field, change.before)}</span>
        {" → "}
        <span>{plainValue(change.field, change.after)}</span>
      </span>
    </li>
  );
}

function RuleChangeLine({ change }: { change: NetworkPolicyRuleChange }) {
  if (change.change === "changed") {
    return (
      <li className="flex items-start gap-3 text-sm">
        <Dot className="bg-warning" />
        <div className="min-w-0 space-y-0.5">
          <div className="font-medium text-warning">Changed</div>
          {change.before ? (
            <div className="text-muted-foreground">
              Before: <RuleText rule={change.before} />
            </div>
          ) : null}
          {change.after ? (
            <div>
              After: <RuleText rule={change.after} />
            </div>
          ) : null}
        </div>
      </li>
    );
  }
  const added = change.change === "added";
  const rule = added ? change.after : change.before;
  return (
    <li className="flex items-start gap-3 text-sm">
      <Dot className={added ? "bg-success" : "bg-destructive"} />
      <div className="min-w-0">
        <span className={`font-medium ${added ? "text-success" : "text-destructive"}`}>
          {added ? "Added" : "Removed"}
        </span>{" "}
        {rule ? <RuleText rule={rule} /> : <span className="font-mono">{change.id}</span>}
      </div>
    </li>
  );
}

/**
 * Semantic change list between two stored revisions. It is a display, not a replayable patch.
 * Provenance (time, digest, rollback) comes from `from`/`to` only.
 */
export function PolicyDiffView({ diff }: { diff: NetworkPolicyDiff }) {
  const { counts } = diff;
  const groups = new Map<string, NetworkPolicyRuleChange[]>();
  for (const change of diff.rules) {
    const list = groups.get(change.scope) ?? [];
    list.push(change);
    groups.set(change.scope, list);
  }
  const shown = diff.rules.length + diff.settings.length;
  const rollbackNote =
    diff.to.rolled_back_from_revision !== null
      ? `r${diff.to.revision} is a rollback copy of r${diff.to.rolled_back_from_revision}.`
      : null;

  return (
    <div className="space-y-5">
      <div className="space-y-1 text-[0.8125rem] text-muted-foreground">
        <div>
          r{diff.from.revision} (<TimeAgo iso={diff.from.published_at} />) → r{diff.to.revision} (
          <TimeAgo iso={diff.to.published_at} />)
        </div>
        {rollbackNote ? <div>{rollbackNote}</div> : null}
        <div>
          Content hashes <span className="font-mono">{shortHash(diff.from.body_sha256)}</span> →{" "}
          <span className="font-mono">{shortHash(diff.to.body_sha256)}</span> (content integrity
          only)
        </div>
      </div>

      {!diff.content_changed ? (
        <p className="rounded-xl border border-border/70 px-4 py-3 text-sm">
          {diff.to.rolled_back_from_revision === diff.from.revision
            ? `Same content as r${diff.from.revision}.`
            : `Same content as r${diff.from.revision}: the rules and settings are identical.`}
        </p>
      ) : (
        <>
          <div className="flex flex-wrap gap-x-6 gap-y-2">
            <Count label="added" value={counts.added_rules} dot="bg-success" />
            <Count label="removed" value={counts.removed_rules} dot="bg-destructive" />
            <Count label="changed" value={counts.changed_rules} dot="bg-warning" />
            <Count
              label="settings changed"
              value={counts.changed_settings}
              dot="bg-muted-foreground"
            />
          </div>
          <p className="text-xs text-muted-foreground">
            {plural(counts.total_rules_from, "rule")} in r{diff.from.revision},{" "}
            {plural(counts.total_rules_to, "rule")} in r{diff.to.revision}.
          </p>

          {diff.settings.length > 0 ? (
            <div className="space-y-2">
              <h4 className="text-sm font-medium">Settings</h4>
              <ul className="space-y-1.5">
                {diff.settings.map((change) => (
                  <SettingLine key={change.field} change={change} />
                ))}
              </ul>
            </div>
          ) : null}

          {[...groups.entries()].map(([scope, changes]) => (
            <div key={scope} className="space-y-2">
              <h4 className="text-sm font-medium">{scopeLabel(scope)}</h4>
              <ul className="space-y-1.5">
                {changes.map((change) => (
                  <RuleChangeLine key={`${change.id}-${change.change}`} change={change} />
                ))}
              </ul>
            </div>
          ))}

          {diff.truncated || diff.omitted_changes > 0 ? (
            <p role="status" className="text-[0.8125rem] text-warning">
              Showing the first {shown} of {shown + diff.omitted_changes} changes;{" "}
              {diff.omitted_changes} more omitted.
            </p>
          ) : null}
        </>
      )}
    </div>
  );
}
