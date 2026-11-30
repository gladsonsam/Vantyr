import { useId, useRef, useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { Download, KeyRound, Network, RefreshCw, Undo2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Spinner } from "@vantyr/ui/components/spinner";
import { apiUrl, errorText, isApiError } from "@/api/client";
import { homeWebProtection, homeWifiKey } from "@/api/endpoints/homeWebProtection";
import { routerEnterprise, type EnterprisePreview } from "@/api/endpoints/routerEnterprise";
import { routerAccess, type AccessPreview } from "@/api/endpoints/routerAccess";
import { useNow } from "../lib/useNow";

export function PersonalSignin({
  home,
  router,
  revision,
}: {
  home: string;
  router: string;
  revision: number;
}) {
  const heading = useId();
  const selected = useQuery({
    queryKey: homeWifiKey(home),
    queryFn: () => homeWebProtection.wifi(home),
    retry: false,
  });
  const scope = selected.data?.scope?.connection_id === router ? selected.data.scope : null;
  const service = useQuery({
    queryKey: ["network", home, "personal-wifi"],
    queryFn: () => routerEnterprise.service(home),
    retry: false,
  });
  const history = useQuery({
    queryKey: ["network", home, "router", router, "enterprise"],
    queryFn: () => routerEnterprise.history(home, router),
    retry: false,
  });
  const [preview, setPreview] = useState<EnterprisePreview | null>(null);
  const [accessPreview, setAccessPreview] = useState<AccessPreview | null>(null);
  const [approved, setApproved] = useState(false);
  const [restore, setRestore] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const requestIds = useRef(new Map<string, string>());
  const now = useNow([preview?.plan.expires_at, accessPreview?.plan.expires_at]);
  const active = history.data?.reviews.find((item) => item.has_effects && !item.recovered);
  const review = useMutation({
    retry: false,
    mutationFn: async () => {
      if (!scope) throw new Error("Choose Home Wi-Fi first.");
      const signin = await routerEnterprise.preview(home, router, revision, scope.revision);
      const access = await routerAccess.preview(home, router, revision, scope.revision);
      return [signin, access] as const;
    },
    onSuccess: (value) => {
      setPreview(value[0]);
      setAccessPreview(value[1]);
      setApproved(false);
      setResult(null);
      void history.refetch();
    },
  });
  const change = useMutation({
    retry: false,
    mutationFn: async (action: "apply" | "recover") => {
      const id = action === "apply" ? preview?.plan_id : active?.plan_id;
      if (!id) throw new Error("Review personal sign-in first.");
      if (action === "apply") {
        if (!accessPreview) throw new Error("Review network access with this switch first.");
        const key = `${accessPreview.plan_id}:access`;
        const requestId = requestIds.current.get(key) ?? crypto.randomUUID();
        requestIds.current.set(key, requestId);
        const network = await routerAccess.change(
          home,
          router,
          "apply",
          accessPreview.plan_id,
          requestId,
        );
        if (network.state !== "applied_verified")
          throw new Error("Check the network access attempt before switching Wi-Fi sign-in.");
      }
      const key = `${id}:${action}`;
      const requestId = requestIds.current.get(key) ?? crypto.randomUUID();
      requestIds.current.set(key, requestId);
      return routerEnterprise.change(home, router, action, id, requestId);
    },
    onSuccess: (value) => {
      setResult(value.state);
      setPreview(null);
      setAccessPreview(null);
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
    scope &&
    preview.connection_revision === revision &&
    preview.scope_revision === scope.revision &&
    Date.parse(preview.plan.expires_at) > now &&
    accessPreview &&
    accessPreview.connection_revision === revision &&
    accessPreview.scope_revision === scope.revision &&
    Date.parse(accessPreview.plan.expires_at) > now;
  if (!scope && !active) return null;
  return (
    <section aria-labelledby={heading} className="space-y-4 border-t border-border pt-5">
      <div className="flex items-center justify-between gap-3">
        <h2 id={heading} className="flex items-center gap-2 font-medium">
          <KeyRound className="size-5 text-muted-foreground" aria-hidden="true" />
          Personal sign-in
        </h2>
        <Button
          variant="ghost"
          size="icon"
          aria-label="Refresh personal sign-in"
          disabled={busy}
          onClick={() => {
            void service.refetch();
            void history.refetch();
          }}
        >
          <RefreshCw className="size-4" aria-hidden="true" />
        </Button>
      </div>
      {service.isPending || history.isPending ? (
        <Spinner />
      ) : active ? (
        <div className="space-y-3">
          <p role="status" className="text-sm">
            {active.state === "applied_verified"
              ? "Wi-Fi sign-in configured. Phone setup remains."
              : "Check this switch before trying again."}
          </p>
          <label className="flex items-start gap-2 text-sm">
            <Checkbox
              checked={restore}
              onCheckedChange={(value) => setRestore(value === true)}
              disabled={busy}
            />
            Restore the previous Wi-Fi sign-in. Connected devices may need to rejoin.
          </label>
          <Button
            variant="outline"
            disabled={busy || !restore}
            onClick={() => change.mutate("recover")}
          >
            <Undo2 className="size-4" aria-hidden="true" />
            Restore sign-in
          </Button>
        </div>
      ) : service.data ? (
        <div className="flex flex-wrap items-center justify-between gap-3">
          <span className="text-sm">Use family accounts on {scope?.network.label}.</span>
          <Button variant="outline" disabled={busy} onClick={() => review.mutate()}>
            {review.isPending ? <Spinner /> : null}Review switch
          </Button>
        </div>
      ) : (
        <p className="text-sm text-muted-foreground">
          {isApiError(service.error) && [404, 409].includes(service.error.status)
            ? "Account sign-in isn’t configured yet."
            : "Couldn’t check account sign-in. Refresh and try again."}
        </p>
      )}
      {preview ? (
        <div className="space-y-3">
          <p className="text-sm font-medium">{preview.plan.wifi_label}</p>
          {accessPreview?.plan.exceptions.length ? (
            <p className="flex items-center gap-2 text-sm">
              <Network className="size-4 text-muted-foreground" aria-hidden="true" />
              Access needed:{" "}
              {[
                ...new Set(
                  accessPreview.plan.exceptions.map(({ flow }) =>
                    flow.port === 53
                      ? "DNS"
                      : flow.port === 80
                        ? "Welcome page"
                        : flow.port === 443
                          ? "Secure sign-in"
                          : "Web protection",
                  ),
                ),
              ].join(", ")}
            </p>
          ) : null}
          <label className="flex items-start gap-2 text-sm">
            <Checkbox
              checked={approved}
              onCheckedChange={(value) => setApproved(value === true)}
              disabled={busy || !current}
            />
            Switch sign-in and allow the reviewed home services. Connected devices will need to
            rejoin.
          </label>
          <details className="text-sm">
            <summary className="cursor-pointer text-muted-foreground">Setup details</summary>
            <div className="mt-3 space-y-2">
              {preview.plan.normalizes_options ? (
                <p>Set MAC sign-in and Hotspot 2.0 to off before switching.</p>
              ) : null}
              {accessPreview?.plan.exceptions.length ? (
                <ul>
                  {accessPreview.plan.exceptions.map(({ flow }) => (
                    <li
                      key={`${flow.address}:${flow.port}:${flow.protocol}`}
                      className="break-all text-muted-foreground"
                    >
                      {flow.address}:{flow.port} / {flow.protocol.toUpperCase()}
                    </li>
                  ))}
                </ul>
              ) : null}

              <p>Phones must trust the Wi-Fi certificate. Web protection is set up separately.</p>
              <a
                className="inline-flex items-center gap-2 underline underline-offset-4"
                href={apiUrl(
                  `/network/households/${encodeURIComponent(home)}/personal-wifi/certificate`,
                )}
              >
                <Download className="size-4" aria-hidden="true" />
                Wi-Fi certificate
              </a>
              <p className="break-all text-muted-foreground">
                Server: {preview.service.server_name}
              </p>
            </div>
          </details>
          {!current ? (
            <p role="status" className="text-sm text-muted-foreground">
              This review expired. Review the switch again.
            </p>
          ) : null}
          <Button disabled={busy || !approved || !current} onClick={() => change.mutate("apply")}>
            {change.isPending ? <Spinner /> : <KeyRound className="size-4" aria-hidden="true" />}
            Switch sign-in
          </Button>
        </div>
      ) : null}
      {result ? (
        <p role="status" className="text-sm">
          {result === "applied_verified"
            ? "Wi-Fi settings saved. Finish setup on a phone."
            : result === "restored_verified"
              ? "Previous sign-in restored."
              : "Check this attempt before trying again."}
        </p>
      ) : null}
      {review.error || change.error || history.error ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(review.error ?? change.error ?? history.error)}
        </p>
      ) : null}
    </section>
  );
}
