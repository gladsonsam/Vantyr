import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";

/** A failure that stays on the page until it is dismissed or retried. */
export function ErrorBanner({
  message,
  actionLabel,
  onAction,
}: {
  message: string;
  actionLabel: string;
  onAction: () => void;
}) {
  return (
    <ActionNotice title={message} action={<RetryButton onClick={onAction} label={actionLabel} />} />
  );
}

/** Why a save or delete failed, shown inside the dialog that asked for it (the page behind it is out of sight). */
export function DialogError({
  prefix,
  message,
}: {
  prefix: string;
  message: string | null | undefined;
}) {
  if (!message) return null;
  return (
    <div
      role="alert"
      className="rounded-lg bg-destructive/10 px-3 py-2 text-sm break-words text-destructive"
    >
      {prefix}: {message}
    </div>
  );
}
