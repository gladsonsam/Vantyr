import type { ReactNode } from "react";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Skeleton } from "@vantyr/ui/components/skeleton";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionEmpty } from "@/components/common/SectionCard";

/**
 * The frame of a rule's history: title, a load failure with Try again, then the list.
 * A failed load never reads as "nothing happened yet".
 */
export function HistoryDialog({
  open,
  title,
  note,
  loading,
  error,
  errorPrefix,
  empty,
  emptyText,
  onRetry,
  onClose,
  children,
}: {
  open: boolean;
  title: string;
  /** Said when only the latest entries are listed. */
  note?: string;
  loading: boolean;
  /** Why the history could not be loaded, when it could not. */
  error: string | null;
  errorPrefix: string;
  empty: boolean;
  emptyText: string;
  onRetry: () => void;
  onClose: () => void;
  children: ReactNode;
}) {
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
    >
      <DialogContent className="max-h-[calc(100dvh-1rem)] overflow-y-auto sm:max-w-[min(48rem,calc(100%-2rem))]">
        <DialogHeader>
          <DialogTitle className="break-words">{title}</DialogTitle>
        </DialogHeader>
        {error && (
          <ActionNotice title={errorPrefix} action={<RetryButton onClick={onRetry} />}>
            {error}
          </ActionNotice>
        )}
        {loading ? (
          <Skeleton className="h-48 w-full rounded-xl" />
        ) : !empty ? (
          <div className="max-h-[min(55dvh,30rem)] overflow-y-auto overscroll-contain rounded-lg border border-border/60">
            {children}
          </div>
        ) : error ? null : (
          <SectionEmpty>{emptyText}</SectionEmpty>
        )}
        {note ? <p className="text-sm text-muted-foreground">{note}</p> : null}
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
