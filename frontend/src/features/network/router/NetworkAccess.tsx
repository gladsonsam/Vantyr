import { useId, useRef, useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { Check, CircleAlert, Network, RefreshCw, Undo2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import { homeWebProtection, homeWifiKey } from "@/api/endpoints/homeWebProtection";
import { routerAccess, type AccessPreview } from "@/api/endpoints/routerAccess";
import { useNow } from "../lib/useNow";

function service(port: number) {
  if (port === 53) return "DNS";
  if (port === 80) return "Welcome page";
  if (port === 443) return "Secure sign-in";
  return "Web protection";
}
export function NetworkAccess({
  home,
  router,
  revision,
}: {
  home: string;
  router: string;
  revision: number;
}) {
  const heading = useId();
  const saved = useQuery({
    queryKey: homeWifiKey(home),
    queryFn: () => homeWebProtection.wifi(home),
    retry: false,
  });
  const selected = saved.data?.scope?.connection_id === router ? saved.data.scope : null;
  const history = useQuery({
    queryKey: ["network", home, "router", router, "access"],
    queryFn: () => routerAccess.history(home, router),
    retry: false,
  });
  const [preview, setPreview] = useState<AccessPreview | null>(null);
  const [approved, setApproved] = useState(false);
  const [restore, setRestore] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const requestIds = useRef(new Map<string, string>());
  const now = useNow([preview?.plan.expires_at]);
  const pendingRecovery = history.data?.reviews.find((item) => item.has_effects && !item.recovered);
  const review = useMutation({
    retry: false,
    mutationFn: () => {
      if (!selected) throw new Error("Choose Home Wi-Fi first.");
      return routerAccess.preview(home, router, revision, selected.revision);
    },
    onSuccess: (value) => {
      setPreview(value);
      setApproved(false);
      setResult(null);
      void history.refetch();
    },
  });
  const change = useMutation({
    retry: false,
    mutationFn: (action: "apply" | "recover") => {
      const planId = action === "apply" ? preview?.plan_id : pendingRecovery?.plan_id;
      if (!planId) throw new Error("Review network access first.");
      const key = `${planId}:${action}`;
      const requestId = requestIds.current.get(key) ?? crypto.randomUUID();
      requestIds.current.set(key, requestId);
      return routerAccess.change(home, router, action, planId, requestId);
    },
    onSuccess: (value) => {
      setResult(value.state);
      setPreview(null);
    },
    onSettled: () => {
      setApproved(false);
      setRestore(false);
      void history.refetch();
    },
  });
  const busy = review.isPending || change.isPending;
  const current =
    preview &&
    selected &&
    preview.connection_revision === revision &&
    preview.scope_revision === selected.revision &&
    Date.parse(preview.plan.expires_at) > now;
  const error = review.error ?? change.error ?? saved.error ?? history.error;
  const services = [...new Set(preview?.plan.flows.map((flow) => service(flow.port)) ?? [])];
  if (saved.isPending) return <Spinner />;
  if (!selected && !pendingRecovery) return null;
  return (
    <section aria-labelledby={heading} className="space-y-4 border-t border-border pt-5">
      <div className="flex items-center justify-between gap-3">
        <h2 id={heading} className="flex items-center gap-2 font-medium">
          <Network className="size-5 text-muted-foreground" aria-hidden="true" />
          Network access
        </h2>
        <Button
          variant="ghost"
          size="icon"
          aria-label="Refresh network access"
          disabled={busy}
          onClick={() => {
            void history.refetch();
            void saved.refetch();
          }}
        >
          <RefreshCw className="size-4" aria-hidden="true" />
        </Button>
      </div>
      {selected ? (
        <div className="flex flex-wrap items-center justify-between gap-3">
          <span className="text-sm">{selected.network.label}</span>
          <Button
            variant="outline"
            disabled={busy || !!pendingRecovery}
            onClick={() => review.mutate()}
          >
            {review.isPending ? <Spinner /> : null}Check network access
          </Button>
        </div>
      ) : null}
      {preview ? (
        <div className="space-y-3">
          <ul className="space-y-2 text-sm">
            {services.map((name) => {
              const needsChange = preview.plan.exceptions.some(
                (item) => service(item.flow.port) === name,
              );
              return (
                <li key={name} className="flex items-center justify-between gap-3">
                  <span>{name}</span>
                  <span className="inline-flex items-center gap-2 text-muted-foreground">
                    {needsChange ? (
                      <CircleAlert className="size-4" aria-hidden="true" />
                    ) : (
                      <Check className="size-4" aria-hidden="true" />
                    )}
                    {needsChange ? "Access rule needed" : "No rule change"}
                  </span>
                </li>
              );
            })}
          </ul>
          <details className="text-sm">
            <summary className="cursor-pointer text-muted-foreground">Access details</summary>
            <ul className="mt-2 space-y-1">
              {preview.plan.flows.map((flow) => (
                <li
                  key={`${flow.address}:${flow.port}:${flow.protocol}`}
                  className="break-all text-muted-foreground"
                >
                  {flow.address}:{flow.port} / {flow.protocol.toUpperCase()}
                </li>
              ))}
            </ul>
          </details>
          {preview.plan.exceptions.length ? (
            <>
              <label className="flex items-center gap-2 text-sm">
                <Checkbox
                  checked={approved}
                  onCheckedChange={(value) => setApproved(value === true)}
                  disabled={busy}
                />
                Allow this network to reach these services
              </label>
              <Button
                disabled={!approved || !current || busy}
                onClick={() => change.mutate("apply")}
              >
                {change.isPending ? <Spinner /> : null}Allow access
              </Button>
              {!current ? (
                <p className="text-sm text-muted-foreground">Check again to refresh this review.</p>
              ) : null}
            </>
          ) : (
            <p role="status" className="text-sm">
              No firewall changes needed.
            </p>
          )}
          <p className="text-xs text-muted-foreground">
            Your phone’s connection is checked during setup.
          </p>
        </div>
      ) : null}
      {result ? (
        <p role="status" className="text-sm">
          {result === "applied_verified"
            ? "Access rules saved. Continue with phone setup."
            : result === "restored_verified"
              ? "Vantyr’s access rules removed."
              : "This change needs a fresh check before continuing."}
        </p>
      ) : null}
      {pendingRecovery ? (
        <div className="space-y-3">
          <p className="text-sm">
            {pendingRecovery.state === "applied_verified"
              ? "Vantyr’s network access rules are saved."
              : "A previous access change needs attention."}
          </p>
          <details className="text-sm">
            <summary className="cursor-pointer text-muted-foreground">
              Restore previous access
            </summary>
            <div className="mt-3 space-y-3">
              <label className="flex items-center gap-2">
                <Checkbox
                  checked={restore}
                  onCheckedChange={(value) => setRestore(value === true)}
                  disabled={busy || pendingRecovery.state === "running"}
                />
                Remove only the rules Vantyr added
              </label>
              <Button
                variant="outline"
                disabled={!restore || busy || pendingRecovery.state === "running"}
                onClick={() => change.mutate("recover")}
              >
                <Undo2 className="size-4" aria-hidden="true" />
                Restore access
              </Button>
            </div>
          </details>
        </div>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
    </section>
  );
}
