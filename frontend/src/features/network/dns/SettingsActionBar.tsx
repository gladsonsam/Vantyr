import { useState, type ReactNode } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { cn } from "@/lib/utils";

/**
 * The save controls for one settings card, laid out like Arcane's settings pages: an "unsaved changes"
 * note on the left, then Discard (outline) and a wider Save on the right. It sticks to the bottom of the
 * card while you scroll, and a stale-version warning sits above it.
 */
export function SettingsActionBar({
  dirty,
  note,
  warning,
  secondary,
  onDiscard,
  onSave,
  saveLabel = "Save",
  saveDisabled,
  busy,
}: {
  dirty: boolean;
  /** Shown when nothing is unsaved: what saving does, or what is already saved. */
  note?: ReactNode;
  warning?: ReactNode;
  /** An extra action on the right, such as a confirmed reset. */
  secondary?: ReactNode;
  onDiscard: () => void;
  onSave: () => void;
  saveLabel?: string;
  saveDisabled?: boolean;
  busy?: boolean;
}) {
  return (
    <div className="sticky bottom-0 z-10 space-y-2 border-t border-border/60 bg-card/95 px-5 py-3 backdrop-blur">
      {warning ? (
        <p role="status" className="text-sm text-warning">
          {warning}
        </p>
      ) : null}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <span
          className={cn("text-[0.8125rem]", dirty ? "text-warning" : "text-muted-foreground")}
          role="status"
        >
          {dirty ? "Unsaved changes" : note}
        </span>
        <div className="flex flex-wrap items-center justify-end gap-2">
          {secondary}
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
    </div>
  );
}

/** A plain button that asks first, for a reset that overwrites saved settings. */
export function ConfirmButton({
  label,
  title,
  body,
  confirmLabel,
  disabled,
  onConfirm,
}: {
  label: string;
  title: string;
  /** One short sentence, only when the title doesn't say it all. */
  body?: ReactNode;
  confirmLabel: string;
  disabled?: boolean;
  onConfirm: () => void | Promise<unknown>;
}) {
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  return (
    <>
      <Button variant="outline" size="sm" disabled={disabled} onClick={() => setOpen(true)}>
        {label}
      </Button>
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
