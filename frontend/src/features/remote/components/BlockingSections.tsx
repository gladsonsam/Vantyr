import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { Plus, Trash2 } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { Link as RouterLink } from "react-router-dom";
import type { AgentInfo, AppBlockRule } from "@/api/types";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { Switch } from "@/components/common/SettingsSwitch";
import { AppMark } from "@/features/activity/AppMark";
import {
  capabilityAvailable,
  capabilityNeedsCaution,
  capabilityStatus,
} from "@/features/agent-detail/lib/agentCapabilities";
import {
  capabilityPhrase,
  deleteConsequence,
  type InternetBlocker,
  resolvedScopeKind,
  scopeLabel,
} from "@/features/remote/lib/blocking";
import { cn } from "@/lib/utils";

/**
 * What the internet switch in the device header can't say: it didn't load, a rule elsewhere decides,
 * or this device can't be blocked. Nothing otherwise.
 */
export function InternetNotice({
  failed,
  blocker,
  info,
  onReload,
}: {
  failed: boolean;
  blocker: InternetBlocker | null;
  info?: AgentInfo | null;
  onReload: () => void;
}) {
  if (failed)
    return (
      <ActionNotice
        title="Couldn’t load internet access"
        action={<RetryButton onClick={onReload} />}
      />
    );
  if (blocker)
    return (
      <ActionNotice
        tone="warning"
        title={`Internet is blocked by ${blocker.rule}`}
        action={
          <Button
            variant="outline"
            size="sm"
            nativeButton={false}
            render={<RouterLink to={blocker.to} />}
          >
            Open rule
          </Button>
        }
      >
        That rule is for {blocker.appliesTo}.
      </ActionNotice>
    );
  const problem = capabilityProblem(info, "network_blocking", "Internet blocking");
  return problem ? <ActionNotice tone="warning" title={problem} /> : null;
}

/** One sentence when the device can't, or may not be able to, do this; null when it can. */
function capabilityProblem(
  info: AgentInfo | null | undefined,
  capability: "network_blocking" | "app_blocking",
  what: string,
): string | null {
  const phrase = capabilityPhrase(capabilityStatus(info, capability));
  if (!capabilityAvailable(info, capability)) return `${what} isn’t available here (${phrase})`;
  if (capabilityNeedsCaution(info, capability)) return `${what} may not work here (${phrase})`;
  return null;
}

interface RulesProps {
  agentId: string;
  loading: boolean;
  rules: AppBlockRule[];
  available: boolean;
  info?: AgentInfo | null;
  error: string | null;
  togglingId: number | null;
  deletingId: number | null;
  onReload: () => void;
  onAdd: () => void;
  onToggle: (rule: AppBlockRule) => void;
  onAskDelete: (rule: AppBlockRule) => void;
}

/** Apps that are closed whenever they start on this device, with a switch and a delete per rule. */
export function AppRulesSection({
  agentId,
  loading,
  rules,
  available,
  info,
  error,
  togglingId,
  deletingId,
  onReload,
  onAdd,
  onToggle,
  onAskDelete,
}: RulesProps) {
  const problem = capabilityProblem(info, "app_blocking", "App blocking");
  return (
    <>
      {problem ? <ActionNotice tone="warning" title={problem} /> : null}
      {error ? <ActionNotice title={error} action={<RetryButton onClick={onReload} />} /> : null}
      <SectionCard
        title="Blocked apps"
        rows
        action={
          <Button variant="outline" size="sm" disabled={!available} onClick={onAdd}>
            <Plus /> Block an app
          </Button>
        }
      >
        {rules.map((r) => (
          <RuleRow
            key={r.id}
            agentId={agentId}
            rule={r}
            disabled={!available || togglingId === r.id}
            deleting={deletingId === r.id}
            onToggle={onToggle}
            onAskDelete={onAskDelete}
          />
        ))}
        {rules.length === 0 && !error ? (
          <SectionEmpty>{loading ? "Loading…" : "No apps are blocked"}</SectionEmpty>
        ) : null}
      </SectionCard>
    </>
  );
}

function RuleRow({
  agentId,
  rule,
  disabled,
  deleting,
  onToggle,
  onAskDelete,
}: {
  agentId: string;
  rule: AppBlockRule;
  disabled: boolean;
  deleting: boolean;
  onToggle: (rule: AppBlockRule) => void;
  onAskDelete: (rule: AppBlockRule) => void;
}) {
  const kind = resolvedScopeKind(rule);
  const scope = kind === "agent" ? "" : scopeLabel(kind);
  const app = rule.match_mode === "contains" ? `*${rule.exe_pattern}*` : rule.exe_pattern;
  const name = rule.name === rule.exe_pattern ? "" : rule.name;
  return (
    <div className="flex items-center gap-4 px-5 py-3 transition-colors hover:bg-muted/30">
      <div className={cn("flex min-w-0 flex-1 items-center gap-4", !rule.enabled && "opacity-50")}>
        <AppMark agentId={agentId} exeName={rule.exe_pattern} name={rule.exe_pattern} />
        <span
          className="min-w-0 flex-1 truncate text-sm font-medium"
          title={
            rule.match_mode === "contains" ? `Any app with “${rule.exe_pattern}” in its name` : app
          }
        >
          {app}
        </span>
        <span
          className="min-w-0 flex-1 truncate text-sm text-muted-foreground max-sm:hidden"
          title={name || undefined}
        >
          {name}
        </span>
        <span className="w-24 shrink-0 text-sm text-muted-foreground">{scope}</span>
      </div>
      <Switch
        className="after:absolute after:-inset-y-3 after:-inset-x-1 after:content-[''] pointer-fine:after:hidden"
        checked={rule.enabled}
        disabled={disabled}
        onCheckedChange={() => onToggle(rule)}
        aria-label={`${rule.exe_pattern}${scope ? ` (${scope.toLowerCase()})` : ""}: block this app`}
      />
      <Button
        variant="ghost"
        size="icon-sm"
        className="text-muted-foreground hover:text-destructive max-sm:size-9 pointer-coarse:size-9"
        aria-label={`Delete rule for ${rule.exe_pattern}`}
        title="Delete rule"
        disabled={deleting}
        onClick={() => onAskDelete(rule)}
      >
        <Trash2 />
      </Button>
    </div>
  );
}

export function DeleteRuleDialog({
  rule,
  deleting,
  onCancel,
  onConfirm,
}: {
  rule: AppBlockRule | null;
  deleting: boolean;
  onCancel: () => void;
  onConfirm: (rule: AppBlockRule) => void;
}) {
  return (
    <AlertDialog
      open={rule !== null}
      onOpenChange={(open) => {
        if (!open) onCancel();
      }}
    >
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {rule ? `Stop blocking ${rule.name || rule.exe_pattern}?` : "Delete block rule?"}
          </AlertDialogTitle>
          {rule && deleteConsequence(rule) ? (
            <AlertDialogDescription>{deleteConsequence(rule)}</AlertDialogDescription>
          ) : null}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={deleting}>Cancel</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={deleting}
            onClick={() => {
              if (rule) onConfirm(rule);
            }}
          >
            {deleting && <Spinner />} Delete
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
