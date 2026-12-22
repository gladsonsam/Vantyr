import type { ReactNode } from "react";
import { Alert, AlertDescription, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { cn } from "@/lib/utils";

/**
 * A problem or a pending task together with the thing to do about it: icon, what happened, one line
 * of detail, and the button. It stops growing at a readable width, so the button stays near the text.
 */
export function ActionNotice({
  tone = "error",
  title,
  icon,
  className,
  children,
  action,
}: {
  tone?: "error" | "warning" | "info";
  title: ReactNode;
  icon?: ReactNode;
  className?: string;
  /** One line of detail under the title. */
  children?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <Alert
      variant={tone === "error" ? "destructive" : tone === "warning" ? "warning" : "default"}
      role={tone === "error" ? "alert" : "status"}
      icon={icon}
      className={cn("max-w-3xl", className)}
    >
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-x-6 gap-y-2.5">
        <div className="min-w-0 flex-1 basis-56">
          <AlertTitle className="break-words">{title}</AlertTitle>
          {children ? <AlertDescription>{children}</AlertDescription> : null}
        </div>
        {action ? <div className="flex shrink-0 items-center gap-2">{action}</div> : null}
      </div>
    </Alert>
  );
}

/** The usual answer to something that did not load. */
export function RetryButton({
  onClick,
  pending = false,
  label = "Try again",
}: {
  onClick: () => void;
  pending?: boolean;
  label?: string;
}) {
  return (
    <Button variant="outline" size="sm" disabled={pending} onClick={onClick}>
      {pending && <Spinner />} {label}
    </Button>
  );
}
