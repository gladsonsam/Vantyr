import { createContext, useContext, useMemo, type ReactNode } from "react";
import { Navigate } from "react-router-dom";
import { Spinner } from "@vantyr/ui/components/spinner";
import { Button } from "@vantyr/ui/components/button";
import { useDnsManagement } from "@/api/queries/dnsManagement";
import type { DnsDesiredView, DnsSupportedView } from "@/api/types";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { CONFLICT_MESSAGE, useDnsEditor, type DnsEditor } from "./dnsEditor";

interface DnsManagement {
  householdId: string;
  desired: DnsDesiredView | null;
  supported: DnsSupportedView;
  editor: DnsEditor;
}

const Context = createContext<DnsManagement | null>(null);

/**
 * One saved config and one editor for every DNS sub-page, so a conflict, a message or an unsaved draft is
 * the same wherever you are in DNS. Administrators only; it shows the conflict, error and saved notices
 * once, above whichever page is open. Mount it keyed by source and household.
 */
export function DnsManagementProvider({
  householdId,
  children,
}: {
  householdId: string;
  children: ReactNode;
}) {
  const query = useDnsManagement(householdId);
  const desired = query.data?.desired ?? null;
  const editor = useDnsEditor(householdId, desired);
  const supported = query.data?.supported;
  const context = useMemo(
    () => (supported ? { householdId, desired, supported, editor } : null),
    [householdId, desired, supported, editor],
  );

  if (query.isPending) {
    return (
      <div className="flex items-center justify-center gap-2 rounded-xl border border-border/70 bg-card/10 py-12 text-sm text-muted-foreground">
        <Spinner /> Loading…
      </div>
    );
  }
  if (query.isError) {
    return (
      <LoadFailedCard
        message="Couldn’t load the DNS configuration."
        onRetry={() => void query.refetch()}
      />
    );
  }
  return (
    <Context.Provider value={context}>
      <div className="space-y-6">
        {editor.conflict ? (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border/70 bg-card/10 px-5 py-4 text-sm"
          >
            <span className="text-warning">
              {CONFLICT_MESSAGE} Reload to see the latest before changing anything.
            </span>
            <Button variant="outline" size="sm" onClick={editor.reload}>
              Reload
            </Button>
          </div>
        ) : null}
        {editor.error && !editor.conflict ? (
          <p role="alert" className="text-sm text-destructive">
            {editor.error}
          </p>
        ) : null}
        {editor.message ? (
          <p role="status" className="text-sm text-muted-foreground">
            {editor.message}
          </p>
        ) : null}
        {children}
      </div>
    </Context.Provider>
  );
}

export function RequireDnsManagement({
  children,
}: {
  children: (management: DnsManagement) => ReactNode;
}) {
  const management = useContext(Context);
  if (!management) return <Navigate to="/network/dns" replace />;
  return <>{children(management)}</>;
}
