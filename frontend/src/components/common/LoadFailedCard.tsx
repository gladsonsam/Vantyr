import { CloudAlert } from "lucide-react";
import { RetryButton } from "./ActionNotice";
import { EmptyState } from "./EmptyState";

/**
 * Stands in for a section whose data could not be loaded. It deliberately has no form: blank fields would
 * read as "nothing is set" and saving them would overwrite what the server still holds.
 */
export function LoadFailedCard({
  message,
  detail,
  onRetry,
}: {
  message: string;
  /** What the server said, when it helps. */
  detail?: string;
  onRetry: () => void;
}) {
  return (
    <div role="alert">
      <EmptyState
        title={message.replace(/\.$/, "")}
        description={detail}
        icon={<CloudAlert />}
        iconVariant="icon"
        action={<RetryButton onClick={onRetry} />}
      />
    </div>
  );
}
