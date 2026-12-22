import { useEffect, useLayoutEffect, useRef, type ReactNode } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Label } from "@vantyr/ui/components/label";
import { STALE_MESSAGE } from "./dnsEditor";

export function Field({
  label,
  id,
  error,
  children,
}: {
  label: string;
  id: string;
  error?: string | null;
  children: ReactNode;
}) {
  return (
    <div className="space-y-2">
      <Label htmlFor={id}>{label}</Label>
      {children}
      {error ? (
        <p role="alert" className="text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}

/**
 * Render inside a dialog's body (it mounts only while open): pins a fresh basis on open, and shows
 * a non-dismissable notice with Reload when the pinned basis is no longer the latest.
 */
export function DnsBasisGuard({
  stale,
  onOpen,
  onReload,
}: {
  stale: boolean;
  onOpen: () => void;
  onReload: () => void;
}) {
  const open = useRef(onOpen);
  useEffect(() => {
    open.current = onOpen;
  }, [onOpen]);
  useLayoutEffect(() => {
    open.current();
  }, []);
  if (!stale) return null;
  return (
    <div role="alert" className="flex flex-wrap items-center justify-between gap-3 text-sm">
      <span className="text-warning">{STALE_MESSAGE}</span>
      <Button type="button" variant="outline" size="sm" onClick={onReload}>
        Reload
      </Button>
    </div>
  );
}
