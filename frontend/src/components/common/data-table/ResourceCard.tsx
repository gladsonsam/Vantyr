import type { MouseEventHandler, ReactNode } from "react";
import { cn } from "@/lib/utils";

/**
 * An outlined card: an optional picture, then hairline-split parts: a header (icon tile, title,
 * actions, context line), optional details and a footer. Hover is a flat border change.
 */
export function ResourceCard({
  selected = false,
  onClick,
  media,
  icon,
  title,
  actions,
  context,
  fields,
  footer,
  children,
  className,
  "data-device": device,
}: {
  selected?: boolean;
  onClick?: MouseEventHandler<HTMLDivElement>;
  /** Edge-to-edge picture above the header. */
  media?: ReactNode;
  icon?: ReactNode;
  title: ReactNode;
  actions?: ReactNode;
  context?: ReactNode;
  fields?: ReactNode;
  footer?: ReactNode;
  children?: ReactNode;
  className?: string;
  /** Names the device this card stands for, so its page can grow out of the card. */
  "data-device"?: string;
}) {
  return (
    <div
      data-slot="resource-card"
      data-device={device}
      data-state={selected ? "selected" : undefined}
      role={onClick ? "button" : undefined}
      tabIndex={onClick ? 0 : undefined}
      onClick={
        onClick
          ? (event) => {
              if (event.target instanceof Element && event.target.closest("[data-card-actions]"))
                return;
              onClick(event);
            }
          : undefined
      }
      onKeyDown={
        onClick
          ? (event) => {
              if (
                event.target !== event.currentTarget ||
                (event.key !== "Enter" && event.key !== " ")
              )
                return;
              event.preventDefault();
              event.currentTarget.click();
            }
          : undefined
      }
      className={cn(
        "flex h-full min-w-0 flex-col overflow-hidden rounded-xl border border-border/70 bg-card/40 text-sm transition-colors hover:border-foreground/25",
        onClick && "cursor-pointer",
        selected && "border-primary/60 hover:border-primary/60",
        className,
      )}
    >
      {media ? <div className="relative">{media}</div> : null}
      <div className="flex min-w-0 flex-1 flex-col divide-y divide-border/40 px-4">
        <header className="flex min-w-0 flex-col gap-2 py-3">
          <div className="flex min-w-0 items-start gap-3">
            {icon ? <div className="shrink-0">{icon}</div> : null}
            <div className="min-w-0 flex-1">{title}</div>
            {actions ? (
              <div className="-mr-2 flex shrink-0 items-center" data-card-actions>
                {actions}
              </div>
            ) : null}
          </div>
          {context ? (
            <div className="flex min-w-0 items-center gap-1.5 truncate text-xs text-muted-foreground">
              {context}
            </div>
          ) : null}
        </header>
        {fields}
        {children}
        {footer ? (
          <footer
            className="mt-auto flex flex-wrap items-center justify-between gap-x-4 gap-y-1.5 py-2 text-xs text-muted-foreground tabular-nums"
            data-card-actions
          >
            {footer}
          </footer>
        ) : null}
      </div>
    </div>
  );
}
