import type { ReactNode } from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import { Spinner } from "@vantyr/ui/components/spinner";

/** Keep destructive confirmation and its in-flight dismissal guard consistent. */
export function ConfirmDeleteDialog({
  open,
  pending,
  title,
  confirmLabel = "Delete",
  children,
  onClose,
  onConfirm,
}: {
  open: boolean;
  pending: boolean;
  title: string;
  /** The confirm button's text. Say what happens ("Revoke"), not just "Delete". */
  confirmLabel?: string;
  /** Only what the title can't say, in one short sentence. Leave it out when the title is enough. */
  children?: ReactNode;
  onClose: () => void;
  onConfirm: () => void;
}) {
  return (
    <AlertDialog
      open={open}
      onOpenChange={(open) => {
        if (!open && !pending) onClose();
      }}
    >
      <AlertDialogContent className="sm:max-w-md">
        <AlertDialogHeader>
          <AlertDialogTitle>{title}</AlertDialogTitle>
          {children ? <AlertDialogDescription>{children}</AlertDialogDescription> : null}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={pending}>Cancel</AlertDialogCancel>
          <AlertDialogAction variant="destructive" disabled={pending} onClick={onConfirm}>
            {pending && <Spinner />} {confirmLabel}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
