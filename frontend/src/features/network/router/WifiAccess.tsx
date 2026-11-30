import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RefreshCw, Wifi } from "lucide-react";
import { z } from "zod";
import { get, postJsonRes } from "@/api/client";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

const stateSchema = z.enum([
  "running",
  "applied_verified",
  "already_applied",
  "restored_verified",
  "already_restored",
  "uncertain",
  "rejected",
]);
const operationSchema = z.object({ state: stateSchema, kind: z.string() });
const historySchema = z.object({
  plans: z
    .array(
      z.object({
        id: z.uuid(),
        revision: z.number().int().positive(),
        closed_at: z.iso.datetime({ offset: true }).nullable(),
        device_label: z.string().max(480),
        operation: operationSchema.nullable(),
      }),
    )
    .max(128),
});
const labels: Record<z.infer<typeof stateSchema>, string> = {
  running: "Needs a check",
  applied_verified: "Access allowed",
  already_applied: "Access allowed",
  restored_verified: "Access revoked",
  already_restored: "Access not allowed",
  uncertain: "Needs a check",
  rejected: "Not changed",
};

/** Recorded outcomes, not a live connectivity or installed-trust indicator. */
export function WifiAccess({ home, router }: { home: string; router: string }) {
  const client = useQueryClient();
  const key = ["network", home, "router", router, "wifi-access"];
  const base = `/network/households/${encodeURIComponent(home)}/controllers/${encodeURIComponent(router)}/wifi-access`;
  const [confirm, setConfirm] = useState<string | null>(null);
  const [needsCheck, setNeedsCheck] = useState<Set<string>>(() => new Set());
  const [message, setMessage] = useState("");
  const query = useQuery({
    queryKey: key,
    queryFn: async () => historySchema.parse(await get<unknown>(base)),
    retry: false,
  });
  const change = useMutation({
    retry: false,
    mutationFn: async ({
      id,
      revision,
      action,
    }: {
      id: string;
      revision: number;
      action: "verify" | "revoke";
    }) => {
      setMessage("");
      const response = await postJsonRes<unknown>(`${base}/${encodeURIComponent(id)}/${action}`, {
        request_id: crypto.randomUUID(),
        expected_revision: revision,
        approved: action === "revoke",
      });
      return z.object({ operation: operationSchema }).parse(response);
    },
    onSuccess: (result, request) => {
      setConfirm(null);
      setNeedsCheck((current) => {
        const next = new Set(current);
        if (["running", "uncertain"].includes(result.operation.state)) next.add(request.id);
        else next.delete(request.id);
        return next;
      });
      if (["running", "uncertain"].includes(result.operation.state))
        setMessage("The router needs another check.");
      void client.invalidateQueries({ queryKey: key });
    },
    onError: (_error, request) => {
      setConfirm(null);
      setNeedsCheck((current) => new Set(current).add(request.id));
      setMessage("Couldn’t confirm the result. Check access before another change.");
      void client.invalidateQueries({ queryKey: key });
    },
  });
  if (query.isPending || (query.isSuccess && query.data.plans.every((p) => !p.operation)))
    return null;
  return (
    <section
      aria-labelledby="wifi-access-heading"
      className="space-y-3 border-t border-border pt-5"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 id="wifi-access-heading" className="flex items-center gap-2 font-medium">
          <Wifi className="size-5 text-muted-foreground" aria-hidden="true" />
          Wi-Fi access
        </h2>
        <Button
          variant="ghost"
          size="icon"
          aria-label="Refresh Wi-Fi access"
          disabled={query.isFetching || change.isPending}
          onClick={() => void query.refetch()}
        >
          <RefreshCw className="size-4" aria-hidden="true" />
        </Button>
      </div>
      {query.isError ? (
        <p role="alert" className="text-sm text-destructive">
          Couldn’t load Wi-Fi access. Refresh to try again.
        </p>
      ) : query.data ? (
        <ul className="divide-y divide-border">
          {query.data.plans
            .filter((plan) => plan.operation)
            .map((plan) => {
              const state = plan.operation!.state;
              const busy = change.isPending && change.variables?.id === plan.id;
              const allowed = [
                "applied_verified",
                "already_applied",
                "uncertain",
                "running",
              ].includes(state);
              return (
                <li key={plan.id} className="flex flex-wrap items-center gap-3 py-3">
                  <div className="min-w-0 flex-1">
                    <p className="break-words text-sm font-medium">{plan.device_label}</p>
                    <p className="text-xs text-muted-foreground">Last result: {labels[state]}</p>
                  </div>
                  {plan.closed_at ? null : confirm === plan.id ? (
                    <>
                      <span className="w-full text-sm">Revoke Wi-Fi for {plan.device_label}?</span>
                      <Button
                        variant="destructive"
                        disabled={change.isPending}
                        onClick={() =>
                          change.mutate({ id: plan.id, revision: plan.revision, action: "revoke" })
                        }
                      >
                        Confirm revoke
                      </Button>
                      <Button
                        variant="ghost"
                        disabled={change.isPending}
                        onClick={() => setConfirm(null)}
                      >
                        Cancel
                      </Button>
                    </>
                  ) : (
                    <>
                      <Button
                        variant="outline"
                        disabled={change.isPending}
                        onClick={() =>
                          change.mutate({ id: plan.id, revision: plan.revision, action: "verify" })
                        }
                      >
                        {busy ? <Spinner /> : null}Check
                      </Button>
                      {allowed ? (
                        <Button
                          variant="ghost"
                          disabled={change.isPending || needsCheck.has(plan.id)}
                          onClick={() => setConfirm(plan.id)}
                        >
                          Revoke access
                        </Button>
                      ) : null}
                    </>
                  )}
                </li>
              );
            })}
        </ul>
      ) : null}
      {message ? (
        <p role="status" className="text-sm text-muted-foreground">
          {message}
        </p>
      ) : null}
    </section>
  );
}
