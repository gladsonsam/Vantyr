import { useState } from "react";
import { Globe } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import type { DomainCount } from "@/features/network/runtime/types";
import { cn } from "@/lib/utils";
import { ServiceIcon } from "../ServiceIcon";

const FIRST = 5;
const MAX = 10;

/** The names asked for most, each with a thin bar against the busiest one. */
export function TopDomains({
  title,
  rows,
  tone,
}: {
  title: string;
  rows: DomainCount[];
  tone: "neutral" | "blocked";
}) {
  const [expanded, setExpanded] = useState(false);
  if (rows.length === 0) return null;
  const max = Math.max(1, ...rows.map((row) => row.count));
  return (
    <div className="min-w-0">
      <h4 className="text-sm font-medium text-muted-foreground">{title}</h4>
      <ul className="mt-1">
        {rows.slice(0, expanded ? MAX : FIRST).map((row) => (
          <li key={row.domain} className="flex items-center gap-3 py-2">
            <ServiceIcon name={row.domain} domain fallback={Globe} className="size-4 shrink-0" />
            <div className="min-w-0 flex-1 space-y-1.5">
              <div className="flex items-baseline justify-between gap-3 text-sm">
                <span className="truncate" title={row.domain}>
                  {row.domain}
                </span>
                <span className="shrink-0 text-muted-foreground tabular-nums">
                  {row.count.toLocaleString()}
                </span>
              </div>
              <div className="h-1 overflow-hidden rounded-full bg-muted">
                <div
                  className={cn(
                    "h-full rounded-full",
                    tone === "blocked" ? "bg-destructive" : "bg-primary",
                  )}
                  style={{ width: `${(row.count / max) * 100}%` }}
                />
              </div>
            </div>
          </li>
        ))}
      </ul>
      {rows.length > FIRST ? (
        <Button
          variant="ghost"
          size="sm"
          className="-ml-3 text-muted-foreground"
          onClick={() => setExpanded((current) => !current)}
        >
          {expanded ? "Show less" : "Show more"}
        </Button>
      ) : null}
    </div>
  );
}
