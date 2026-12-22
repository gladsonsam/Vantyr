import { useCallback, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { BellRing } from "lucide-react";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { errorText } from "@/api";
import { ruleQueries } from "@/api/queries/rules";
import type { Agent, AgentGroup, AlertRule } from "@/api/types";
import { AlertRuleDialog, type AlertRuleDialogTarget } from "./components/AlertRuleDialog";
import { AlertRuleHistoryDialog } from "./components/AlertRuleHistoryDialog";
import { AlertRuleList, type AlertRuleAction } from "./components/AlertRuleList";
import { RuleTabLayout } from "./components/RuleTabLayout";
import { useAlertRuleHistory } from "./hooks/useAlertRuleHistory";
import { useAlertRuleMutations } from "./hooks/useAlertRuleMutations";
import { useRuleListView } from "./hooks/useRuleListView";
import { channelLabel, ruleTitle, ruleTrigger, scopeLabels } from "./lib/alertRuleSummary";

const NO_RULES: AlertRule[] = [];

const toRules = (d: { rules: AlertRule[] }) => d.rules ?? NO_RULES;

interface AlertRulesTabProps {
  groups: AgentGroup[];
  agents: Agent[];
}

export function AlertRulesTab({ groups, agents }: AlertRulesTabProps) {
  const rulesQuery = useQuery({ ...ruleQueries.alertRules(), select: toRules });
  const rules = rulesQuery.data ?? NO_RULES;

  const [ruleDialog, setRuleDialog] = useState<AlertRuleDialogTarget>(null);
  const [deleteRule, setDeleteRule] = useState<AlertRule | null>(null);
  const [historyRule, setHistoryRule] = useState<AlertRule | null>(null);
  const history = useAlertRuleHistory(historyRule?.id ?? null);

  const agentsById = useMemo(() => Object.fromEntries(agents.map((a) => [a.id, a])), [agents]);

  const { toggle, save, remove, actionError, setActionError } = useAlertRuleMutations({
    onSaved: () => setRuleDialog(null),
    onDeleted: () => setDeleteRule(null),
  });
  const haystack = useCallback(
    (r: AlertRule) => [
      r.name,
      r.pattern,
      channelLabel(r.channel),
      ruleTrigger(r),
      ...scopeLabels(r.scopes, groups, agentsById),
    ],
    [groups, agentsById],
  );
  const list = useRuleListView(rules, haystack);

  const openRuleDialog = (target: NonNullable<AlertRuleDialogTarget>) => {
    save.reset();
    setRuleDialog(target);
  };
  const onAction = (r: AlertRule, action: AlertRuleAction) => {
    if (action === "history") setHistoryRule(r);
    else if (action === "edit") openRuleDialog({ mode: "edit", rule: r });
    else {
      remove.reset();
      setDeleteRule(r);
    }
  };

  return (
    <RuleTabLayout
      noun="alert rules"
      createLabel="New rule"
      query={rulesQuery}
      total={rules.length}
      list={list}
      empty={{ title: "No alert rules yet", icon: <BellRing /> }}
      actionError={actionError}
      onDismissAction={() => setActionError(null)}
      onCreate={() => openRuleDialog({ mode: "create" })}
      rows={
        <AlertRuleList
          rules={list.displayed}
          groups={groups}
          agentsById={agentsById}
          switchesDisabled={toggle.isPending}
          onToggle={(r) => {
            setActionError(null);
            toggle.mutate(r);
          }}
          onAction={onAction}
        />
      }
      dialogs={
        <AlertRuleDialogs
          groups={groups}
          agents={agents}
          ruleDialog={ruleDialog}
          saving={save.isPending}
          saveError={save.isError ? errorText(save.error) : null}
          onSave={(id, body) => save.mutate({ id, body })}
          onCloseRule={() => {
            setRuleDialog(null);
            save.reset();
          }}
          deleteRule={deleteRule}
          deleting={remove.isPending}
          deleteError={remove.isError ? errorText(remove.error) : null}
          onDelete={() => deleteRule && remove.mutate(deleteRule)}
          onCloseDelete={() => setDeleteRule(null)}
          historyRule={historyRule}
          history={history}
          onCloseHistory={() => setHistoryRule(null)}
        />
      }
    />
  );
}

/** The edit form, the delete confirmation and the history: each reports its own failure inside itself. */
function AlertRuleDialogs({
  groups,
  agents,
  ruleDialog,
  saving,
  saveError,
  onSave,
  onCloseRule,
  deleteRule,
  deleting,
  deleteError,
  onDelete,
  onCloseDelete,
  historyRule,
  history,
  onCloseHistory,
}: {
  groups: AgentGroup[];
  agents: Agent[];
  ruleDialog: AlertRuleDialogTarget;
  saving: boolean;
  saveError: string | null;
  onSave: React.ComponentProps<typeof AlertRuleDialog>["onSave"];
  onCloseRule: () => void;
  deleteRule: AlertRule | null;
  deleting: boolean;
  deleteError: string | null;
  onDelete: () => void;
  onCloseDelete: () => void;
  historyRule: AlertRule | null;
  history: ReturnType<typeof useAlertRuleHistory>;
  onCloseHistory: () => void;
}) {
  return (
    <>
      <AlertRuleDialog
        target={ruleDialog}
        groups={groups}
        agents={agents}
        saving={saving}
        error={saveError}
        onSave={onSave}
        onClose={onCloseRule}
      />
      <ConfirmDeleteDialog
        open={deleteRule !== null}
        pending={deleting}
        title={`Delete “${deleteRule ? ruleTitle(deleteRule) : ""}”?`}
        onClose={onCloseDelete}
        onConfirm={onDelete}
      >
        Its history goes too. This can’t be undone.
        {deleteError && (
          <span role="alert" className="mt-2 block text-destructive">
            Couldn’t delete it: {deleteError}
          </span>
        )}
      </ConfirmDeleteDialog>
      <AlertRuleHistoryDialog
        rule={historyRule}
        events={history.events}
        loading={history.loading}
        error={history.error ? errorText(history.error) : null}
        truncated={history.truncated}
        onRetry={history.refetch}
        onClose={onCloseHistory}
      />
    </>
  );
}
