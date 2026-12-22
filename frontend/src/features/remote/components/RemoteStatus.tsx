import { useRef } from "react";
import { CircleAlert, Info } from "lucide-react";
import { Alert, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { Popover, PopoverContent, PopoverTrigger } from "@vantyr/ui/components/popover";

/** A fixed-height status slot: errors and details never change the screen's layout. */
export function RemoteStatus({
  error,
  note,
  onReconnect,
}: {
  error: string;
  note: string;
  onReconnect?: (() => void) | null;
}) {
  const statusRef = useRef<HTMLDivElement>(null);
  const stale = /geometry|capture.*(?:changed|stale|session)|display.*changed|fresh.*frame/i.test(
    error,
  );
  const title = error
    ? stale
      ? "Screen changed"
      : "Remote session needs attention"
    : "Session status";
  const detail = error || note || "Ready to view.";
  // Nothing wrong: one quiet line, not a box. The slot keeps its height so an error moves nothing.
  if (!error)
    return (
      <div ref={statusRef} className="remote-status-slot">
        <p
          role="status"
          aria-live="polite"
          aria-atomic="true"
          className="truncate px-1 text-xs text-muted-foreground"
        >
          {note}
        </p>
      </div>
    );
  return (
    <div ref={statusRef} className="remote-status-slot">
      <Alert
        variant={error ? "destructive" : "default"}
        role="status"
        aria-live="polite"
        aria-atomic="true"
        className="h-full min-w-0 content-center py-2.5"
      >
        {error ? <CircleAlert aria-hidden="true" /> : <Info aria-hidden="true" />}
        <AlertTitle className="min-w-0 truncate">{title}</AlertTitle>
        <div className="remote-status-summary col-start-2 flex min-w-0 items-center gap-2">
          <span className="remote-status-copy min-w-0 flex-1 truncate text-xs text-muted-foreground">
            {stale ? "Reconnect the screen, then take control again." : detail}
          </span>
          <Popover>
            <PopoverTrigger render={<Button variant="ghost" size="sm" />}>Details</PopoverTrigger>
            <PopoverContent
              portalContainer={statusRef}
              className="max-w-[calc(100vw-2rem)] space-y-2 break-words text-sm"
            >
              <h4 className="font-medium">{title}</h4>
              <p>{detail}</p>
              {onReconnect && error ? (
                <Button variant="outline" size="sm" onClick={onReconnect}>
                  Reconnect screen
                </Button>
              ) : null}
            </PopoverContent>
          </Popover>
          {onReconnect && stale ? (
            <Button
              className="remote-status-reconnect"
              variant="outline"
              size="sm"
              onClick={onReconnect}
            >
              Reconnect
            </Button>
          ) : null}
        </div>
      </Alert>
    </div>
  );
}
