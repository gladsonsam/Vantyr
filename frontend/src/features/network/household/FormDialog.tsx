import { useState, type FormEvent, type ReactNode } from "react";
import { Pencil, Plus } from "lucide-react";
import { errorText } from "@/api";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@vantyr/ui/components/dialog";
import { Spinner } from "@vantyr/ui/components/spinner";

/** Resolve `onSubmit` with this to keep the dialog open and show the message (e.g. “No changes”). */
export interface FormNotice {
  notice: string;
}

function noticeOf(result: unknown): string | null {
  if (typeof result !== "object" || result === null || !("notice" in result)) return null;
  const { notice } = result as FormNotice;
  return typeof notice === "string" ? notice : null;
}

/** A short admin form in a dialog. `onSubmit` rejects to show its message; resolving closes it. */
export function FormDialog({
  trigger,
  edit = false,
  open: controlledOpen,
  onOpenChange,
  title,
  submitLabel,
  canSubmit,
  disabledReason,
  onSubmit,
  onReset,
  footerExtra,
  children,
}: {
  /** The button that opens the dialog. Omit it when `open` is controlled, e.g. from a row menu. */
  trigger?: string;
  /** Controlled open state, for a dialog opened from elsewhere (no trigger button is rendered). */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  /** An edit dialog: a quiet ghost trigger with a pencil instead of the outlined add button. */
  edit?: boolean;
  title: string;
  submitLabel: string;
  canSubmit: boolean;
  /** Shown instead of the form fields when something the form needs doesn't exist yet. */
  disabledReason?: string;
  onSubmit: () => Promise<unknown>;
  onReset: () => void;
  /** Rendered under the fields and messages, above the footer (e.g. a delete section). */
  footerExtra?: ReactNode;
  children: ReactNode;
}) {
  const [innerOpen, setInnerOpen] = useState(false);
  const controlled = controlledOpen !== undefined;
  const open = controlled ? controlledOpen : innerOpen;
  const setOpen = (next: boolean) => {
    if (controlled) onOpenChange?.(next);
    else setInnerOpen(next);
  };
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const change = (next: boolean) => {
    if (busy) return;
    setOpen(next);
    if (!next) {
      setError(null);
      setNotice(null);
      onReset();
    }
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!canSubmit || busy) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const message = noticeOf(await onSubmit());
      if (message) {
        setNotice(message);
        return;
      }
      setOpen(false);
      onReset();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={change}>
      {controlled ? null : (
        <DialogTrigger render={<Button variant={edit ? "ghost" : "outline"} size="sm" />}>
          {edit ? <Pencil /> : <Plus />} {trigger}
        </DialogTrigger>
      )}
      <DialogContent className="flex flex-col gap-0 overflow-hidden p-0 sm:max-w-md">
        <form onSubmit={(event) => void submit(event)} className="flex min-h-0 flex-1 flex-col">
          <DialogHeader className="shrink-0 px-6 pt-6 pr-14 pb-5">
            <DialogTitle>{title}</DialogTitle>
          </DialogHeader>
          <div className="grid min-h-0 flex-1 content-start gap-5 overflow-y-auto px-6 pt-1 pb-6">
            {disabledReason ? (
              <p className="text-sm text-muted-foreground">{disabledReason}</p>
            ) : (
              children
            )}
            {error ? (
              <p role="alert" className="text-sm text-destructive">
                {error}
              </p>
            ) : null}
            {notice ? (
              <p role="status" className="text-sm text-muted-foreground">
                {notice}
              </p>
            ) : null}
            {footerExtra}
          </div>
          <DialogFooter className="static m-0 shrink-0 pt-0">
            <DialogClose render={<Button type="button" variant="outline" disabled={busy} />}>
              Cancel
            </DialogClose>
            <Button type="submit" disabled={!canSubmit || busy || Boolean(disabledReason)}>
              {busy ? <Spinner /> : null}
              {submitLabel}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
