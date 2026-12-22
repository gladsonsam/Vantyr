import { Globe } from "lucide-react";
import { AppMark } from "@/features/activity/AppMark";
import { parseRecallContext } from "@/features/recall/lib/recallContext";
import { prettyAppLabel } from "@/lib/appNames";

/**
 * The app (and site) that was in front when a capture was taken. Always read from the supplied
 * capture, never from live telemetry, and silent when the device could not tell.
 */
export function RecallCaptureContext({ agentId, context }: { agentId: string; context: unknown }) {
  const parsed = parseRecallContext(context);
  if (!parsed) return null;
  const app = parsed.window.status === "observed" ? parsed.window.app : null;
  const site = parsed.browser.status === "observed" ? parsed.browser.url_host : null;
  if (!app && !site) return null;
  const elsewhere = parsed.monitor_relation === "other" ? " on another display" : "";
  return (
    <span
      title={`In front when this was captured${elsewhere}`}
      className="flex min-w-0 items-center gap-3 text-sm text-muted-foreground"
    >
      {app ? (
        <span className="flex min-w-0 items-center gap-1.5">
          <AppMark
            agentId={agentId}
            exeName={app}
            name={prettyAppLabel({ exeName: app })}
            size={16}
          />
          <span className="truncate">{prettyAppLabel({ exeName: app })}</span>
        </span>
      ) : null}
      {site ? (
        <span className="flex min-w-0 items-center gap-1.5">
          <Globe className="size-3.5 shrink-0" aria-hidden="true" />
          <span className="truncate">{site}</span>
        </span>
      ) : null}
    </span>
  );
}
