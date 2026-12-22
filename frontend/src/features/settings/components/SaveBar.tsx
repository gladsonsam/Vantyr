import type { ReactNode } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

/** The last row of a settings card: only there while something typed has not been saved. */
export function SaveBar({
  dirty,
  saving,
  invalid = false,
  saveLabel = "Save",
  note,
  onSave,
  onDiscard,
}: {
  dirty: boolean;
  saving: boolean;
  /** Something typed cannot be saved yet; the field itself says why. */
  invalid?: boolean;
  saveLabel?: string;
  /** What saving will change, when the button alone does not say it. */
  note?: ReactNode;
  onSave: () => void;
  onDiscard: () => void;
}) {
  if (!dirty && !saving) return null;
  return (
    <div className="flex flex-wrap items-center justify-end gap-2 px-5 py-3">
      {note ? <p className="mr-auto min-w-0 text-sm text-muted-foreground">{note}</p> : null}
      <Button variant="ghost" disabled={saving} onClick={onDiscard}>
        Discard
      </Button>
      <Button disabled={saving || invalid} onClick={onSave}>
        {saving && <Spinner />} {saveLabel}
      </Button>
    </div>
  );
}
