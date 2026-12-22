import { ChevronLeft, ChevronRight } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";

/** Paging for a list card; nothing for a single page. */
export function ListPagination({
  page,
  pages,
  onPageChange,
}: {
  page: number;
  pages: number;
  onPageChange: (page: number) => void;
}) {
  if (pages <= 1) return null;
  return (
    <div className="flex items-center justify-end gap-1 border-t border-border/50 px-5 py-2">
      <span className="px-2 text-sm text-muted-foreground tabular-nums">
        {page} of {pages}
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        disabled={page <= 1}
        onClick={() => onPageChange(page - 1)}
        aria-label="Previous page"
      >
        <ChevronLeft />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        disabled={page >= pages}
        onClick={() => onPageChange(page + 1)}
        aria-label="Next page"
      >
        <ChevronRight />
      </Button>
    </div>
  );
}
