import { Suspense, useRef } from "react";
import { Outlet, useLocation } from "react-router-dom";
import { Spinner } from "@vantyr/ui/components/spinner";
import { cn } from "@/lib/utils";
import { useEnterOn } from "@/lib/motion";

/**
 * Renders the matched page and eases it in when `page` (by default the address) changes. Only this
 * part waits for a page's code; the menu around it is already there.
 */
export function PageOutlet({ page, className }: { page?: string; className?: string }) {
  const { pathname } = useLocation();
  const ref = useRef<HTMLDivElement>(null);
  useEnterOn(ref, page ?? pathname);
  return (
    <div ref={ref} className={cn("min-w-0", className)}>
      <Suspense
        fallback={
          <div className="flex justify-center py-16">
            <Spinner className="size-5 text-muted-foreground" aria-label="Loading" />
          </div>
        }
      >
        <Outlet />
      </Suspense>
    </div>
  );
}
