import { ArrowUpCircle, RotateCcw } from "lucide-react";
import { Button, buttonVariants } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { useServerVersionPayload } from "@/api/serverVersionStore";
import { normalizeVersion } from "@/features/fleet/lib/fleetUtils";
import type { AgentUpdateState } from "./agentUpdates";

/** What can be done about an old agent, small enough to sit next to its version. */
export function AgentUpdateAction({
  state,
  name,
  canOperate,
  onUpdate,
}: {
  state: AgentUpdateState;
  name: string;
  canOperate: boolean;
  onUpdate: () => void;
}) {
  const payload = useServerVersionPayload();
  const latest = `v${normalizeVersion(payload?.latest_agent_version)}`;
  if (state === "none") return null;
  if (state === "updating")
    return (
      <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
        <Spinner className="size-3" aria-hidden="true" /> Updating
      </span>
    );
  if (state === "manual" && canOperate && payload)
    return (
      <a
        href={payload.releases_url}
        target="_blank"
        rel="noreferrer"
        title={`${latest} has to be installed on the device`}
        className={buttonVariants({ variant: "outline", size: "xs" })}
        onClick={(event) => event.stopPropagation()}
      >
        <ArrowUpCircle className="text-warning" /> Get {latest}
      </a>
    );
  if ((state === "available" || state === "failed") && canOperate)
    return (
      <UpdateButton failed={state === "failed"} name={name} latest={latest} onUpdate={onUpdate} />
    );
  const reason =
    state === "offline"
      ? `${latest} is available. Turn the device on to update.`
      : `${latest} is available`;
  return (
    <span role="img" aria-label={reason} title={reason} className="inline-flex text-warning">
      <ArrowUpCircle className="size-3.5" />
    </span>
  );
}

function UpdateButton({
  failed,
  name,
  latest,
  onUpdate,
}: {
  failed: boolean;
  name: string;
  latest: string;
  onUpdate: () => void;
}) {
  return (
    <Button
      variant="outline"
      size="xs"
      aria-label={failed ? `Update ${name} again` : `Update ${name} to ${latest}`}
      title={failed ? "The last update didn’t finish" : `Update to ${latest}`}
      onClick={(event) => {
        event.stopPropagation();
        onUpdate();
      }}
    >
      {failed ? (
        <RotateCcw className="text-destructive" />
      ) : (
        <ArrowUpCircle className="text-warning" />
      )}
      {failed ? "Try again" : "Update"}
    </Button>
  );
}
