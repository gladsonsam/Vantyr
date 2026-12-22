import { BellRing, History, Pencil } from "lucide-react";
import type { Agent, AgentGroup, AlertRule } from "@/api/types";
import { ruleTitle, ruleTrigger, scopeLabels } from "../lib/alertRuleSummary";
import { RuleAction, RuleMenu, RuleRow, RuleTable } from "./RuleListRow";

export type AlertRuleAction = "history" | "edit" | "delete";

/** One row per alert rule: what it watches and where it applies. The cooldown and screenshot are in its dialog. */
export function AlertRuleList({
  rules,
  groups,
  agentsById,
  switchesDisabled,
  onToggle,
  onAction,
}: {
  rules: AlertRule[];
  groups: AgentGroup[];
  agentsById: Record<string, Agent>;
  /** A change is being saved; further toggles wait for it. */
  switchesDisabled: boolean;
  onToggle: (rule: AlertRule) => void;
  onAction: (rule: AlertRule, action: AlertRuleAction) => void;
}) {
  return (
    <RuleTable label="Alert rules" columns={["Name", "Trigger", "Applies to"]}>
      {rules.map((r) => {
        const title = ruleTitle(r);
        return (
          <RuleRow
            key={r.id}
            enabled={r.enabled}
            icon={BellRing}
            switchLabel={`Enable rule ${title}`}
            switchDisabled={switchesDisabled}
            onToggle={() => onToggle(r)}
            title={title}
            facts={[
              { column: "Trigger", text: ruleTrigger(r) },
              { column: "Applies to", text: scopeLabels(r.scopes, groups, agentsById).join(", ") },
            ]}
            actions={
              <>
                <RuleAction
                  icon={Pencil}
                  label={`Edit ${title}`}
                  onClick={() => onAction(r, "edit")}
                />
                <RuleMenu
                  title={title}
                  items={[
                    { icon: History, label: "History", onClick: () => onAction(r, "history") },
                  ]}
                  onDelete={() => onAction(r, "delete")}
                />
              </>
            }
          />
        );
      })}
    </RuleTable>
  );
}
