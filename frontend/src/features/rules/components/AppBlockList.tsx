import { History, Pencil, ShieldBan } from "lucide-react";
import { AppIcon } from "@/components/common/AppIcon";
import type { Agent, AgentGroup, AppBlockRule } from "@/api/types";
import { appBlockTitle } from "../hooks/useAppBlockMutations";
import { appBlockScopeLabels, scheduleLabels } from "../lib/ruleSummary";
import { RuleAction, RuleMenu, RuleRow, RuleTable } from "./RuleListRow";

export type AppBlockAction = "history" | "edit" | "delete";

const appText = (rule: AppBlockRule) =>
  rule.match_mode === "contains" ? `Contains “${rule.exe_pattern}”` : rule.exe_pattern;

/** One row per app block rule: which app, where it applies and when. */
export function AppBlockList({
  rules,
  groups,
  agentsById,
  contextAgentId,
  switchesDisabled,
  onToggle,
  onAction,
}: {
  rules: AppBlockRule[];
  groups: AgentGroup[];
  agentsById: Record<string, Agent>;
  /** Whose icons the executables are drawn with. */
  contextAgentId: string;
  switchesDisabled: boolean;
  onToggle: (rule: AppBlockRule) => void;
  onAction: (rule: AppBlockRule, action: AppBlockAction) => void;
}) {
  return (
    <RuleTable label="App block rules" columns={["Name", "App", "Applies to", "When"]}>
      {rules.map((r) => {
        const title = appBlockTitle(r);
        return (
          <RuleRow
            key={r.id}
            enabled={r.enabled}
            icon={ShieldBan}
            switchLabel={`Enable block rule ${title}`}
            switchDisabled={switchesDisabled}
            onToggle={() => onToggle(r)}
            title={title}
            facts={[
              {
                column: "App",
                text: appText(r),
                content: (
                  <span className="inline-flex max-w-full items-center gap-2 align-middle">
                    {contextAgentId && (
                      <AppIcon agentId={contextAgentId} exeName={r.exe_pattern} size={16} />
                    )}
                    <span className="truncate">{appText(r)}</span>
                  </span>
                ),
              },
              {
                column: "Applies to",
                text: appBlockScopeLabels(r, groups, agentsById).join(", "),
              },
              { column: "When", text: scheduleLabels(r.schedules).join(", ") },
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
