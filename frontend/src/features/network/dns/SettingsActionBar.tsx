import { useState, type ReactNode } from "react";
import { RotateCcw } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { DropdownMenuItem } from "@vantyr/ui/components/dropdown-menu";
import { Spinner } from "@vantyr/ui/components/spinner";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { RowMenu } from "@/features/network/components/RowMenu";

export const DRAFT_STALE = "This was changed elsewhere. Discard your changes and try again.";
export const DRAFT_OVERWRITES = "This was changed elsewhere. Saving replaces those changes.";

/** Discard and Save for one card. It only exists while there is something to save. */
export function SettingsActionBar({
  dirty,
  warning,
  onDiscard,
  onSave,
  saveLabel = "Save",
  saveDisabled,
  busy,
}: {
  dirty: boolean;
  /** What saving would do that the person may not expect. */
  warning?: ReactNode;
  onDiscard: () => void;
  onSave: () => void;
  saveLabel?: string;
  saveDisabled?: boolean;
  busy?: boolean;
}) {
  if (!dirty && saveDisabled) return null;
  return (
    <div className="flex flex-wrap items-center justify-end gap-x-4 gap-y-2 bg-card/95 px-5 py-3">
      <p role="status" className="mr-auto text-sm text-warning">
        {warning}
      </p>
      <div className="flex items-center gap-2">
        {dirty ? (
          <Button variant="outline" size="sm" disabled={busy} onClick={onDiscard}>
            Discard
          </Button>
        ) : null}
        <Button size="sm" className="min-w-20" disabled={saveDisabled || busy} onClick={onSave}>
          {busy ? <Spinner /> : null}
          {saveLabel}
        </Button>
      </div>
    </div>
  );
}

/** A card's "…" menu, whose last item gives its settings up after asking first. */
export function ResetMenu({
  name,
  label,
  title,
  body,
  confirmLabel,
  disabled,
  onConfirm,
  children,
}: {
  /** What the menu is about, for screen readers. */
  name: string;
  label: string;
  title: string;
  /** One short sentence, only when the title doesn't say it all. */
  body?: ReactNode;
  confirmLabel: string;
  disabled?: boolean;
  onConfirm: () => void | Promise<unknown>;
  /** Other menu items, above the reset. */
  children?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  return (
    <>
      <RowMenu name={name}>
        {children}
        <DropdownMenuItem disabled={disabled} onClick={() => setOpen(true)}>
          <RotateCcw /> {label}
        </DropdownMenuItem>
      </RowMenu>
      <ConfirmDeleteDialog
        open={open}
        pending={pending}
        title={title}
        confirmLabel={confirmLabel}
        onClose={() => setOpen(false)}
        onConfirm={() => {
          setPending(true);
          void Promise.resolve(onConfirm()).finally(() => {
            setPending(false);
            setOpen(false);
          });
        }}
      >
        {body}
      </ConfirmDeleteDialog>
    </>
  );
}
