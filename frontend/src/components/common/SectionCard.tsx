import type { ReactNode } from "react";
import { HelpTip } from "@/components/common/HelpTip";
import { cn } from "@/lib/utils";

/**
 * The one frame for a section of a page: a card whose first row holds the title and the section's
 * action, with the content under it. Everything that belongs to the section is inside the border.
 * `rows` drops the padding and rules off direct children, for lists, tables and setting rows.
 */
export function SectionCard({
  title,
  count,
  help,
  action,
  rows = false,
  id,
  label,
  className,
  bodyClassName,
  children,
}: {
  title?: ReactNode;
  /** How many things are in the list, shown quietly after the title. */
  count?: number;
  /** Only for what someone would otherwise get wrong; never a restatement of the title. */
  help?: ReactNode;
  action?: ReactNode;
  rows?: boolean;
  id?: string;
  /** Names the section for screen readers when there is no visible title. */
  label?: string;
  className?: string;
  bodyClassName?: string;
  children: ReactNode;
}) {
  const hasHeader = Boolean(title || action);
  return (
    <section
      id={id}
      aria-label={label}
      className={cn(
        "flex min-w-0 scroll-mt-6 flex-col overflow-hidden rounded-xl border border-border/70 bg-card/40",
        className,
      )}
    >
      {hasHeader ? (
        <div className="flex min-h-14 flex-wrap items-center justify-between gap-x-4 gap-y-2 px-5 py-2.5">
          <h3 className="flex min-w-0 items-center gap-2 text-[0.9375rem] font-semibold">
            <span className="min-w-0 truncate">{title}</span>
            {count === undefined ? null : (
              <span className="font-normal text-muted-foreground tabular-nums">{count}</span>
            )}
            {help ? <HelpTip>{help}</HelpTip> : null}
          </h3>
          {action ? <div className="flex min-w-0 items-center gap-2">{action}</div> : null}
        </div>
      ) : null}
      <div
        className={cn(
          "min-w-0 flex-1",
          rows
            ? cn("divide-y divide-border/50", hasHeader && "border-t border-border/50")
            : cn("px-5 pb-5", !hasHeader && "pt-5"),
          bodyClassName,
        )}
      >
        {children}
      </div>
    </section>
  );
}

/** What an empty section says: one quiet line, never a second box inside the card. */
export function SectionEmpty({ children }: { children: ReactNode }) {
  return <p className="px-5 py-6 text-center text-sm text-muted-foreground">{children}</p>;
}
