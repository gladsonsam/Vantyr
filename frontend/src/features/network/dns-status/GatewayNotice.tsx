import { Link } from "react-router-dom";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import type { useGatewayProgress } from "./gatewayState";

type Progress = ReturnType<typeof useGatewayProgress>;

const PROBLEM: Partial<Record<NonNullable<Progress["state"]>, { title: string; to: string }>> = {
  failed: {
    title: "The DNS gateway couldn’t apply the latest changes",
    to: "/network/dns/status",
  },
  silent: {
    title: "The DNS gateway isn’t reporting, so changes may not be in use",
    to: "/network/dns/status",
  },
  none: { title: "No DNS gateway is connected yet", to: "/network/gateways" },
};

/** Says so when saved DNS settings are not working on a gateway; nothing when they are. */
export function GatewayNotice({ progress }: { progress: Progress }) {
  const { status, state } = progress;
  if (status.isError)
    return (
      <ActionNotice
        tone="warning"
        title="Couldn’t check the DNS gateway"
        action={<RetryButton onClick={() => void status.refetch()} />}
      />
    );
  const problem = state && PROBLEM[state];
  if (!problem) return null;
  return (
    <ActionNotice
      tone="warning"
      title={problem.title}
      action={
        <Button variant="outline" size="sm" nativeButton={false} render={<Link to={problem.to} />}>
          View gateways
        </Button>
      }
    />
  );
}

/** For a card's header, while a gateway is still picking up the last change. */
export function ApplyingText({ progress }: { progress: Progress }) {
  if (progress.state !== "updating") return null;
  return (
    <span role="status" className="flex items-center gap-2 text-sm text-muted-foreground">
      <Spinner /> Applying…
    </span>
  );
}
