import { fmtFromNow } from "@/lib/utils";
import type { LastRun } from "../hooks/useScheduledScriptRuns";
import { RUN_TONE_CLASS, lastRunText, runCountsSummary } from "../lib/ruleSummary";

/**
 * How the newest run went across the devices it was sent to, and when it fired. `failed` means the run feed
 * couldn't be read, which is not the same as the script never having run.
 */
export function ScriptLastRun({ run, failed }: { run: LastRun | undefined; failed: boolean }) {
  if (failed || !run) return <>{lastRunText(run, failed)}</>;
  const { text, tone } = runCountsSummary(run.counts);
  return (
    <>
      <span className={RUN_TONE_CLASS[tone]}>{text}</span>
      <time dateTime={run.time} className="ml-2 tabular-nums">
        {fmtFromNow(new Date(run.time))}
      </time>
    </>
  );
}
