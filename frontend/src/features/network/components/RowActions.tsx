import { useState, type ReactNode } from "react";
import { DropdownMenuItem } from "@vantyr/ui/components/dropdown-menu";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { RowMenu } from "./RowMenu";

export interface RowAction {
  label: string;
  icon?: ReactNode;
  disabled?: boolean;
  /** Hard to undo: asks first, with this title and at most one short sentence. */
  confirm?: { title: string; detail?: string };
  /** Handles its own errors. The question stays open until a returned promise settles. */
  onSelect: () => unknown;
}

/** A row's "…" menu. Destructive entries ask before they run, so rows need no hold buttons. */
export function RowActions({ name, actions }: { name: string; actions: RowAction[] }) {
  const [asking, setAsking] = useState<RowAction | null>(null);
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  const run = async (action: RowAction) => {
    setPending(true);
    try {
      await action.onSelect();
    } finally {
      setPending(false);
      setOpen(false);
    }
  };
  return (
    <>
      <RowMenu name={name}>
        {actions.map((action) => (
          <DropdownMenuItem
            key={action.label}
            variant={action.confirm ? "destructive" : "default"}
            disabled={action.disabled}
            onClick={() => {
              if (!action.confirm) {
                action.onSelect();
                return;
              }
              setAsking(action);
              setOpen(true);
            }}
          >
            {action.icon}
            {action.label}
          </DropdownMenuItem>
        ))}
      </RowMenu>
      <ConfirmDeleteDialog
        open={open}
        pending={pending}
        title={asking?.confirm?.title ?? ""}
        confirmLabel={asking?.label}
        onClose={() => setOpen(false)}
        onConfirm={() => {
          if (asking) void run(asking);
        }}
      >
        {asking?.confirm?.detail}
      </ConfirmDeleteDialog>
    </>
  );
}
