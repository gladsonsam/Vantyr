import { useState } from "react";
import { Trash2 } from "lucide-react";
import { errorText } from "@/api";
import { useDeleteInventoryMutation } from "@/api/queries/network";
import type { NetworkInventoryDeleteKind } from "@/api/types";
import { HoldAction } from "@/features/network/gateways/HoldAction";

/**
 * Hold-to-delete inside an edit dialog. Deletion is conservative: the server answers 409 with the
 * reasons while anything still references the row, and that text is shown as is, with the dialog
 * left open. On success the lists refresh and the row (and this dialog) goes away.
 */
export function DeleteInventorySection({
  household,
  kind,
  id,
  noun,
  blockedReason,
}: {
  household: string;
  kind: NetworkInventoryDeleteKind;
  id: string;
  noun: string;
  /** When set, delete is disabled and this says why. */
  blockedReason?: string;
}) {
  const remove = useDeleteInventoryMutation(household, kind);
  const [error, setError] = useState<string | null>(null);
  return (
    <div className="space-y-3 border-t border-border/50 pt-4">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <HoldAction
          icon={<Trash2 className="size-4" />}
          ariaLabel={`Hold to delete ${noun}`}
          doneLabel="Deleted"
          disabled={remove.isPending || Boolean(blockedReason)}
          onHold={() => {
            setError(null);
            remove.mutate(id, { onError: (e) => setError(errorText(e)) });
          }}
        >
          Hold to delete
        </HoldAction>
        {blockedReason ? (
          <span className="text-sm text-muted-foreground">{blockedReason}</span>
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}
