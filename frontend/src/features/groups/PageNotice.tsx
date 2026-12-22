import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";

/** A failed refresh above the list, with Try again. */
export function PageNotice({ message, onRetry }: { message: string; onRetry: () => void }) {
  return <ActionNotice title={message} action={<RetryButton onClick={onRetry} />} />;
}
