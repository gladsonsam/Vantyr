import { CalendarClock, Globe } from "lucide-react";
import type { Agent, AgentGroup, InternetBlockRule } from "@/api/types";
import { internetRuleTitle } from "../hooks/useInternetRuleMutations";
import { ruleScopeLabels, scheduleLabels } from "../lib/ruleSummary";
import { RuleAction, RuleMenu, RuleRow, RuleTable } from "./RuleListRow";

export type InternetRuleAction = "schedule" | "delete";

/** One row per internet block rule: who it blocks and when. */
export function InternetRuleList({
  rules,
  linkedId,
  groups,
  agentsById,
  switchesDisabled,
  onToggle,
  onAction,
}: {
  rules: InternetBlockRule[];
  /** The rule the address points at. */
  linkedId: number | null;
  groups: AgentGroup[];
  agentsById: Record<string, Agent>;
  switchesDisabled: boolean;
  onToggle: (rule: InternetBlockRule) => void;
  onAction: (rule: InternetBlockRule, action: InternetRuleAction) => void;
}) {
  return (
    <RuleTable label="Internet block rules" columns={["Name", "Blocks", "When"]}>
      {rules.map((r) => {
        const title = internetRuleTitle(r);
        return (
          <RuleRow
            key={r.id}
            enabled={r.enabled}
            linked={r.id === linkedId}
            icon={Globe}
            switchLabel={`Enable rule ${title}`}
            switchDisabled={switchesDisabled}
            onToggle={() => onToggle(r)}
            title={title}
            facts={[
              { column: "Blocks", text: ruleScopeLabels(r.scopes, groups, agentsById).join(", ") },
              { column: "When", text: scheduleLabels(r.schedules).join(", ") },
            ]}
            actions={
              <>
                <RuleAction
                  icon={CalendarClock}
                  label={`Edit schedule of ${title}`}
                  onClick={() => onAction(r, "schedule")}
                />
                <RuleMenu title={title} onDelete={() => onAction(r, "delete")} />
              </>
            }
          />
        );
      })}
    </RuleTable>
  );
}
