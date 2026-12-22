import { History, Pencil, Play, SquareTerminal } from "lucide-react";
import type { Agent, AgentGroup, ScheduledScript } from "@/api/types";
import type { LastRuns } from "../hooks/useScheduledScriptRuns";
import { lastRunText, ruleScopeLabels, scriptScheduleLabels } from "../lib/ruleSummary";
import { RuleAction, RuleMenu, RuleRow, RuleTable } from "./RuleListRow";
import { ScriptLastRun } from "./ScriptLastRun";

export type ScriptAction = "run" | "history" | "edit" | "delete";

/** One row per scheduled script: where it runs, when it fires and how the last run went. */
export function ScriptList({
  scripts,
  groups,
  agentsById,
  lastRuns,
  runsFailed,
  switchesDisabled,
  runDisabled,
  onToggle,
  onAction,
}: {
  scripts: ScheduledScript[];
  groups: AgentGroup[];
  agentsById: Record<string, Agent>;
  lastRuns: LastRuns;
  /** The run feed couldn't be read, so "last run" is unknown rather than empty. */
  runsFailed: boolean;
  switchesDisabled: boolean;
  runDisabled: boolean;
  onToggle: (script: ScheduledScript) => void;
  onAction: (script: ScheduledScript, action: ScriptAction) => void;
}) {
  return (
    <RuleTable label="Scheduled scripts" columns={["Name", "Runs on", "When", "Last run"]}>
      {scripts.map((r) => {
        const title = r.name || "Unnamed script";
        const run = lastRuns[r.id];
        return (
          <RuleRow
            key={r.id}
            enabled={r.enabled}
            icon={SquareTerminal}
            switchLabel={`Enable script ${title}`}
            switchDisabled={switchesDisabled}
            onToggle={() => onToggle(r)}
            title={title}
            facts={[
              { column: "Runs on", text: ruleScopeLabels(r.scopes, groups, agentsById).join(", ") },
              { column: "When", text: scriptScheduleLabels(r.schedules).join(", ") },
              {
                column: "Last run",
                text: lastRunText(run, runsFailed),
                content: <ScriptLastRun run={run} failed={runsFailed} />,
              },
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
                    {
                      icon: Play,
                      label: "Run now",
                      disabled: runDisabled,
                      onClick: () => onAction(r, "run"),
                    },
                    { icon: History, label: "Run history", onClick: () => onAction(r, "history") },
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
