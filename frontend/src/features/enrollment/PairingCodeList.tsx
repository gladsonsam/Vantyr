import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { useRef, useState } from "react";
import { ChevronDown } from "lucide-react";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { RefreshButton } from "@/components/common/RefreshButton";
import { errorText } from "@/api/client";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn, fmtDateTime, fmtFromNow } from "@/lib/utils";

export interface EnrollmentToken {
  id: string;
  uses_remaining: number;
  created_at: string;
  expires_at: string | null;
  note: string | null;
  used_count: number;
  last_used_at: string | null;
}
export type TokenUse = { used_at: string; agent_name: string; agent_id: string | null };
type UsesState = { loading: boolean; error: string | null; rows: TokenUse[] };

const codeName = (t: EnrollmentToken) => t.note?.trim() || "Pairing code";
const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** Where a code stands: usable, past its expiry, or out of uses (used up or revoked). */
function codeStatus(t: EnrollmentToken, now: number): { label: string; tone: string } {
  const left = t.uses_remaining ?? 0;
  const expired = !!t.expires_at && new Date(t.expires_at).getTime() <= now;
  if (left <= 0) {
    return {
      label: (t.used_count ?? 0) > 0 ? "Used up" : "No longer valid",
      tone: "text-muted-foreground",
    };
  }
  if (expired) return { label: "Expired", tone: "text-muted-foreground" };
  return { label: `${plural(left, "use", "uses")} left`, tone: "text-success" };
}

/** When a usable code stops working; nothing for one that no longer works. */
function codeExpiry(t: EnrollmentToken, now: number): string {
  if ((t.uses_remaining ?? 0) <= 0) return "";
  if (!t.expires_at) return "Never";
  const expires = new Date(t.expires_at);
  return expires.getTime() > now ? fmtFromNow(expires, now) : "";
}

const ROW_GRID =
  "grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 px-5 sm:grid-cols-[minmax(0,1fr)_7rem_6rem_7rem_9rem]";

/** The pairing codes already made: status, uses, and revoke for one or all. */
export function PairingCodeList({
  tokens,
  loading,
  error,
  listedAt,
  onRefresh,
  onRevoke,
  onRevokeAll,
  onListUses,
  onClearError,
}: {
  tokens: EnrollmentToken[];
  loading: boolean;
  error: string | null;
  /** Baseline for "expires in 3h": coarse labels, so the time the card opened is close enough. */
  listedAt: number;
  onRefresh: () => Promise<void>;
  onRevoke: (id: string) => Promise<void>;
  onRevokeAll: () => Promise<void>;
  onListUses: (id: string) => Promise<TokenUse[]>;
  onClearError: () => void;
}) {
  const [uses, setUses] = useState<Record<string, UsesState>>({});
  const [openUses, setOpenUses] = useState<Set<string>>(new Set());
  const [revokeId, setRevokeId] = useState<string | null>(null);
  const [revokeAllOpen, setRevokeAllOpen] = useState(false);
  const [revoking, setRevoking] = useState(false);
  const [dialogError, setDialogError] = useState<string | null>(null);
  const headingRef = useRef<HTMLSpanElement>(null);
  const revokedRef = useRef(false);
  const openerRef = useRef<HTMLElement | null>(null);

  const revocable = tokens.filter((t) => (t.uses_remaining ?? 0) > 0);
  const revokeTarget = tokens.find((t) => t.id === revokeId) ?? null;

  const loadUses = (id: string) => {
    setUses((prev) => ({ ...prev, [id]: { loading: true, error: null, rows: [] } }));
    onListUses(id).then(
      (rows) => setUses((prev) => ({ ...prev, [id]: { loading: false, error: null, rows } })),
      (e: unknown) =>
        setUses((prev) => ({ ...prev, [id]: { loading: false, error: errorText(e), rows: [] } })),
    );
  };
  const toggleUses = (id: string) => {
    const wasOpen = openUses.has(id);
    setOpenUses((prev) => {
      const next = new Set(prev);
      if (wasOpen) next.delete(id);
      else next.add(id);
      return next;
    });
    const cur = uses[id];
    if (!wasOpen && !cur?.loading && !cur?.rows.length) loadUses(id);
  };

  const closeDialogs = () => {
    if (revoking) return;
    setRevokeId(null);
    setRevokeAllOpen(false);
    setDialogError(null);
  };
  const confirm = async (action: () => Promise<void>) => {
    setRevoking(true);
    setDialogError(null);
    onClearError();
    try {
      await action();
      revokedRef.current = true;
      setRevokeId(null);
      setRevokeAllOpen(false);
      await onRefresh();
    } catch (e) {
      setDialogError(errorText(e));
    } finally {
      setRevoking(false);
    }
  };
  const openRevoke = (id: string | null) => {
    openerRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setRevokeId(id);
    setRevokeAllOpen(id === null);
  };
  // Cancel returns to the button that opened the dialog; after a revoke that button may be gone,
  // so focus moves to the list heading instead.
  const finalFocus = () => {
    const revoked = revokedRef.current;
    revokedRef.current = false;
    return (revoked ? headingRef.current : openerRef.current) ?? true;
  };

  return (
    <>
      <SectionCard
        rows
        title={
          <span ref={headingRef} tabIndex={-1} className="outline-none">
            Pairing codes
          </span>
        }
        action={
          <>
            {revocable.length > 0 ? (
              <Button
                variant="outline"
                size="sm"
                disabled={loading}
                onClick={() => openRevoke(null)}
              >
                Revoke all
              </Button>
            ) : null}
            <RefreshButton
              onClick={() => void onRefresh()}
              loading={loading}
              label="Refresh pairing codes"
            />
          </>
        }
      >
        {error ? (
          <div className="px-5 py-4">
            <ActionNotice title={error} action={<RetryButton onClick={() => void onRefresh()} />} />
          </div>
        ) : null}
        {/* A failed load already said so above; an empty list is only reported when the load worked. */}
        {tokens.length === 0 && !error ? (
          <SectionEmpty>{loading ? "Loading…" : "No pairing codes yet"}</SectionEmpty>
        ) : null}
        {tokens.length > 0 ? (
          <>
            <div
              aria-hidden="true"
              className={cn(
                ROW_GRID,
                "hidden py-2 text-xs font-medium text-muted-foreground sm:grid",
              )}
            >
              <span>Name</span>
              <span>Status</span>
              <span>Expires</span>
              <span>Last used</span>
              <span />
            </div>
            <ul className="divide-y divide-border/50">
              {tokens.map((t) => (
                <CodeRow
                  key={t.id}
                  token={t}
                  now={listedAt}
                  uses={uses[t.id]}
                  usesOpen={openUses.has(t.id)}
                  onToggleUses={() => toggleUses(t.id)}
                  onRetryUses={() => loadUses(t.id)}
                  onRevoke={() => openRevoke(t.id)}
                />
              ))}
            </ul>
          </>
        ) : null}
      </SectionCard>

      <AlertDialog open={revokeId !== null} onOpenChange={(open) => !open && closeDialogs()}>
        <AlertDialogContent finalFocus={finalFocus}>
          <AlertDialogHeader>
            <AlertDialogTitle>
              Revoke {revokeTarget ? `“${codeName(revokeTarget)}”` : "this code"}?
            </AlertDialogTitle>
          </AlertDialogHeader>
          {dialogError ? (
            <Alert variant="destructive">
              <AlertDescription>Not revoked. {dialogError}</AlertDescription>
            </Alert>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel disabled={revoking}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={revoking}
              onClick={() => revokeId && void confirm(() => onRevoke(revokeId))}
            >
              {revoking && <Spinner />} Revoke code
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={revokeAllOpen} onOpenChange={(open) => !open && closeDialogs()}>
        <AlertDialogContent finalFocus={finalFocus}>
          <AlertDialogHeader>
            <AlertDialogTitle>
              Revoke {plural(revocable.length, "pairing code", "pairing codes")}?
            </AlertDialogTitle>
          </AlertDialogHeader>
          {dialogError ? (
            <Alert variant="destructive">
              <AlertDescription>Not revoked. {dialogError}</AlertDescription>
            </Alert>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel disabled={revoking}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={revoking}
              onClick={() => void confirm(onRevokeAll)}
            >
              {revoking && <Spinner />} Revoke all
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}

function CodeRow({
  token: t,
  now,
  uses,
  usesOpen,
  onToggleUses,
  onRetryUses,
  onRevoke,
}: {
  token: EnrollmentToken;
  now: number;
  uses: UsesState | undefined;
  usesOpen: boolean;
  onToggleUses: () => void;
  onRetryUses: () => void;
  onRevoke: () => void;
}) {
  const status = codeStatus(t, now);
  const name = codeName(t);
  const used = t.used_count ?? 0;
  const panelId = `code-uses-${t.id}`;
  return (
    <li title={`Created ${fmtDateTime(t.created_at)}`}>
      <div className={cn(ROW_GRID, "min-h-11 py-1.5 text-sm hover:bg-muted/40")}>
        <span className="truncate font-medium">{name}</span>
        <span className={cn("col-start-1 sm:col-start-2", status.tone)}>{status.label}</span>
        <span
          className="hidden text-muted-foreground sm:block"
          title={t.expires_at ? fmtDateTime(t.expires_at) : undefined}
        >
          {codeExpiry(t, now)}
        </span>
        <span className="hidden text-muted-foreground sm:block">
          {t.last_used_at ? <TimeAgo iso={t.last_used_at} /> : null}
        </span>
        <span className="col-start-2 row-span-2 row-start-1 flex justify-end gap-1 sm:col-start-5 sm:row-span-1">
          {used > 0 && (
            <Button
              variant="ghost"
              size="sm"
              aria-expanded={usesOpen}
              aria-controls={panelId}
              aria-label={`${usesOpen ? "Hide" : "Show"} devices that used ${name}`}
              onClick={onToggleUses}
            >
              {plural(used, "use", "uses")}
              <ChevronDown className={cn("transition-transform", usesOpen && "rotate-180")} />
            </Button>
          )}
          {(t.uses_remaining ?? 0) > 0 && (
            <Button variant="ghost" size="sm" aria-label={`Revoke ${name}`} onClick={onRevoke}>
              Revoke
            </Button>
          )}
        </span>
      </div>
      {usesOpen && (
        <div id={panelId} className="px-5 pb-3 pl-9 text-sm">
          <CodeUses uses={uses} onRetry={onRetryUses} />
        </div>
      )}
    </li>
  );
}

/** The devices that joined with a code, and when. */
function CodeUses({ uses, onRetry }: { uses: UsesState | undefined; onRetry: () => void }) {
  if (!uses || uses.loading) {
    return (
      <p role="status" className="flex items-center gap-2 text-muted-foreground">
        <Spinner /> Loading…
      </p>
    );
  }
  if (uses.error) {
    return (
      <ActionNotice title="Couldn’t load the uses" action={<RetryButton onClick={onRetry} />}>
        {uses.error}
      </ActionNotice>
    );
  }
  if (uses.rows.length === 0) return <p className="text-muted-foreground">No uses recorded</p>;
  return (
    <ul className="flex flex-col gap-1.5">
      {uses.rows.map((r) => (
        <li key={`${r.agent_id ?? r.agent_name}-${r.used_at}`} className="flex gap-4">
          <span className="min-w-0 truncate">{r.agent_name}</span>
          <span className="shrink-0 text-muted-foreground">
            <TimeAgo iso={r.used_at} />
          </span>
        </li>
      ))}
    </ul>
  );
}
