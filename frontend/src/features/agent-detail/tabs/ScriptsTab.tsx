import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CircleAlert, CircleCheck, CircleX, Info, Play, TriangleAlert, X } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Textarea } from "@vantyr/ui/components/textarea";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { settingsQueries } from "@/api/queries/settings";
import type { AgentInfo, DashboardRole } from "@/api/types";
import { SectionCard } from "@/components/common/SectionCard";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import {
  capabilityAvailable,
  platformShellOptions,
} from "@/features/agent-detail/lib/agentCapabilities";
import { describeScriptResult, type ScriptOutcome } from "@/features/agent-detail/lib/scriptResult";
import { CapabilityNotice } from "@/features/agent-detail/components/CapabilityNotice";
import { cn } from "@/lib/utils";

interface ScriptsTabProps {
  agentId: string;
  agentInfo?: AgentInfo | null;
  dashboardRole?: DashboardRole | null;
}

const TIMEOUT_SECS = 120;

/** Shown as a placeholder only: a pre-filled box would run on a single click. */
function exampleScriptForShell(shell: string): string {
  if (shell === "sh" || shell === "bash") return "uname -a\nuptime\nfree -h";
  return "Get-ComputerInfo | Select-Object WindowsProductName, OsVersion | Format-List";
}

export function ScriptsTab({ agentId, agentInfo, dashboardRole = null }: ScriptsTabProps) {
  const [chosenShell, setChosenShell] = useState("powershell");
  const [script, setScript] = useState("");
  const capabilitiesQuery = useQuery(settingsQueries.capabilities());
  // `null` while unknown; a failed check counts as "not allowed".
  const remoteOk = capabilitiesQuery.isError
    ? false
    : (capabilitiesQuery.data?.remote_script ?? null);
  const queryClient = useQueryClient();
  const runScript = useMutation({
    mutationFn: (body: { shell: string; script: string; timeout_secs: number }) =>
      api.runAgentScript(agentId, body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["agents"] }),
  });
  const running = runScript.isPending;
  const outcome = useMemo(
    () => (runScript.data ? describeScriptResult(runScript.data) : null),
    [runScript.data],
  );
  const scriptAvailable = capabilityAvailable(agentInfo, "script_execution");
  const shellOptions = useMemo(() => platformShellOptions(agentInfo), [agentInfo]);

  // A shell this agent lacks (a Linux device after PowerShell was picked) falls back to its first option.
  const shell = shellOptions.find((o) => o.value === chosenShell) ?? shellOptions[0];

  const blockedByRole = dashboardRole === "viewer";
  const remoteAllowed = remoteOk === true;
  const scriptControlsDisabled = !remoteAllowed || blockedByRole || running;

  if (!scriptAvailable) {
    return (
      <CapabilityNotice
        info={agentInfo}
        capability="script_execution"
        title="Scripts unavailable"
      />
    );
  }

  return (
    <div className="flex flex-col gap-4">
      <ScriptAvailabilityNotice viewer={blockedByRole} remoteOk={remoteOk} />

      <SectionCard
        title="Run a script"
        action={
          <Select
            value={shell.value}
            disabled={scriptControlsDisabled}
            onValueChange={(next) => {
              if (next) setChosenShell(next);
            }}
          >
            <SelectTrigger aria-label="Shell" size="sm" className="w-44">
              <SelectValue placeholder="Shell" />
            </SelectTrigger>
            <SelectContent>
              {shellOptions.map((o) => (
                <SelectItem key={String(o.value)} value={String(o.value)}>
                  {o.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        }
        bodyClassName="space-y-4"
      >
        <Textarea
          aria-label="Script"
          rows={10}
          className="min-h-56 font-mono text-[13px]"
          value={script}
          placeholder={exampleScriptForShell(shell.value)}
          onChange={(e) => setScript(e.target.value)}
          disabled={scriptControlsDisabled}
          spellCheck={false}
        />
        <div className="flex items-center justify-end gap-2">
          {script ? (
            <Button variant="ghost" disabled={running} onClick={() => setScript("")}>
              Clear
            </Button>
          ) : null}
          <Button
            disabled={scriptControlsDisabled || !script.trim()}
            title={`Runs right away and stops after ${TIMEOUT_SECS / 60} minutes`}
            onClick={() =>
              runScript.mutate({ shell: shell.value, script, timeout_secs: TIMEOUT_SECS })
            }
          >
            {running ? <Spinner /> : <Play />} {running ? "Running…" : "Run"}
          </Button>
        </div>
      </SectionCard>

      {runScript.error && (
        <div
          role="alert"
          className="rounded-lg bg-destructive/10 px-3 py-2 text-sm break-words text-destructive"
        >
          The script didn’t run. {errorText(runScript.error)}
        </div>
      )}

      {outcome && !running && (
        <ScriptResultPanel
          outcome={outcome}
          ranAt={runScript.submittedAt}
          onDismiss={() => runScript.reset()}
        />
      )}
    </div>
  );
}

function ScriptResultPanel({
  outcome,
  ranAt,
  onDismiss,
}: {
  outcome: ScriptOutcome;
  ranAt: number;
  onDismiss: () => void;
}) {
  const Icon =
    outcome.tone === "ok" ? CircleCheck : outcome.tone === "failed" ? CircleX : CircleAlert;
  const output = [outcome.stdout, outcome.stderr].filter(Boolean).join("\n");
  const empty = !outcome.stdout && !outcome.stderr && !outcome.error;
  return (
    <SectionCard
      label="Script result"
      title={
        <span
          role="status"
          title={new Date(ranAt).toLocaleString()}
          className={cn(
            "flex min-w-0 items-center gap-2",
            outcome.tone === "ok"
              ? "text-success"
              : outcome.tone === "failed"
                ? "text-destructive"
                : "text-warning",
          )}
        >
          <Icon className="size-4 shrink-0" aria-hidden="true" />
          <span className="min-w-0 truncate">{outcome.headline}</span>
        </span>
      }
      action={
        <>
          <CopyTextButton text={output || outcome.error || ""} label="Copy" disabled={empty} />
          <Button variant="ghost" size="icon-sm" aria-label="Clear result" onClick={onDismiss}>
            <X />
          </Button>
        </>
      }
      bodyClassName="space-y-4"
    >
      {outcome.error ? <p className="text-sm break-words text-warning">{outcome.error}</p> : null}
      {empty ? <p className="text-sm text-muted-foreground">No output</p> : null}
      <OutputBlock label="Output" text={outcome.stdout} />
      <OutputBlock label="Errors" text={outcome.stderr} error />
    </SectionCard>
  );
}

function OutputBlock({ label, text, error }: { label: string; text: string; error?: boolean }) {
  if (!text) return null;
  return (
    <pre
      tabIndex={0}
      aria-label={label}
      className={cn(
        "max-h-96 overflow-auto font-mono text-[13px] whitespace-pre-wrap break-words focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none",
        error && "text-destructive",
      )}
    >
      {text}
    </pre>
  );
}

function ScriptAvailabilityNotice({
  viewer,
  remoteOk,
}: {
  viewer: boolean;
  remoteOk: boolean | null;
}) {
  return (
    <>
      {viewer && (
        <Alert>
          <Info />
          <AlertTitle>Only operators can run scripts</AlertTitle>
        </Alert>
      )}

      {remoteOk === false && (
        <Alert>
          <TriangleAlert />
          <AlertTitle>Remote scripting is off</AlertTitle>
          <AlertDescription>
            Set <code>ALLOW_REMOTE_SCRIPT_EXECUTION=true</code> on the server and restart it.
          </AlertDescription>
        </Alert>
      )}
    </>
  );
}
