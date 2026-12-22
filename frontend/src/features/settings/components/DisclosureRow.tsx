import type { ReactNode } from "react";
import { ChevronRight } from "lucide-react";

/** A row of a settings card that opens to more rows, for what is looked at now and then. */
export function DisclosureRow({
  label,
  count,
  open,
  children,
}: {
  label: string;
  count?: number;
  /** Starts open. */
  open?: boolean;
  children: ReactNode;
}) {
  return (
    <details className="group" open={open || undefined}>
      <summary className="flex min-h-12 cursor-pointer list-none items-center gap-2 px-5 py-3 text-sm font-semibold outline-none transition-colors hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset [&::-webkit-details-marker]:hidden">
        <ChevronRight
          aria-hidden="true"
          className="size-4 shrink-0 text-muted-foreground transition-transform group-open:rotate-90"
        />
        {label}
        {count === undefined ? null : (
          <span className="font-normal text-muted-foreground tabular-nums">{count}</span>
        )}
      </summary>
      <div className="divide-y divide-border/50 border-t border-border/50">{children}</div>
    </details>
  );
}
