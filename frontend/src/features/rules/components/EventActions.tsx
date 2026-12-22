import { Link } from "react-router-dom";
import { ArrowRight, Eye, EyeOff } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";

/** What an event leads to: the screenshot it took (or that it failed to), and the device's activity then. */
export function EventActions({
  when,
  agentName,
  screenshotId,
  screenshotMissing,
  activityHref,
  onScreenshot,
}: {
  /** The exact time, for the accessible names. */
  when: string;
  agentName: string;
  screenshotId?: number;
  /** The rule asks for a screenshot but none was captured. */
  screenshotMissing: boolean;
  /** The device's activity at this event, once the device is known. */
  activityHref: string | null;
  onScreenshot: (eventId: number) => void;
}) {
  return (
    <div className="flex items-center justify-end gap-1 text-muted-foreground">
      {screenshotId !== undefined && (
        <Button
          variant="ghost"
          size="icon-sm"
          className="pointer-coarse:size-9"
          title="View screenshot"
          aria-label={`View screenshot from ${when}`}
          onClick={() => onScreenshot(screenshotId)}
        >
          <Eye />
        </Button>
      )}
      {screenshotId === undefined && screenshotMissing && (
        <span
          role="img"
          aria-label="Screenshot failed"
          title="Screenshot failed"
          className="inline-flex size-7 items-center justify-center text-warning"
        >
          <EyeOff className="size-4" aria-hidden />
        </span>
      )}
      {activityHref && (
        <Button
          variant="ghost"
          size="icon-sm"
          className="pointer-coarse:size-9"
          nativeButton={false}
          title="Open activity"
          render={<Link aria-label={`Open ${agentName} activity at ${when}`} to={activityHref} />}
        >
          <ArrowRight />
        </Button>
      )}
    </div>
  );
}
