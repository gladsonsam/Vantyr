import { useState } from "react";
import { cn } from "@/lib/utils";

const isLong = (text: string) => text.length > 60 || text.includes("\n");

/** Text on one line; longer text opens in place when pressed. */
export function ExpandableText({ text, className }: { text: string; className?: string }) {
  const [open, setOpen] = useState(false);
  if (!isLong(text)) {
    return (
      <p className={cn("truncate", className)} title={text}>
        {text}
      </p>
    );
  }
  return (
    <button
      type="button"
      aria-expanded={open}
      title={open ? undefined : "Show all"}
      onClick={() => setOpen((value) => !value)}
      className={cn(
        "block w-full min-w-0 rounded-sm text-left outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50",
        open ? "break-words whitespace-pre-wrap [overflow-wrap:anywhere]" : "truncate",
        className,
      )}
    >
      {text}
    </button>
  );
}
