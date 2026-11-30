import { z } from "zod";
import { useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { ArrowRight, Check, CircleAlert, KeyRound, RefreshCw } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import { homeWebProtection, homeWifiKey } from "@/api/endpoints/homeWebProtection";
import {
  routerPortal,
  type PortalOperation,
  type PortalPreview,
} from "@/api/endpoints/routerPortal";
import { useNow } from "../lib/useNow";
import { WifiJoin } from "./WifiJoin";

const dependencyLabels: Record<string, string> = {
  "Private portal entry": "Portal entry",
  "Family sign-in": "Family sign-in",
  "Family access removal": "Automatic access removal",
  "Sign-in reachable before joining": "Sign-in access",
  "Sign-in destinations": "Sign-in servers",
  "Other guest Wi-Fi unchanged": "Other Wi-Fi",
  "Supported portal entry mode": "Router support",
  "Selected Home Wi-Fi": "Home Wi-Fi",
  "Prepared Wi-Fi ownership": "Saved Wi-Fi settings",
};
const states: Record<PortalOperation["state"], string> = {
  running: "Change needs a check",
  uncertain: "Change needs a check",
  rejected: "Settings not changed",
  applied_verified: "Portal settings saved",
  already_applied: "Portal settings match",
  restored_verified: "Previous portal settings restored",
  already_restored: "Previous portal settings match",
};
function signinDestinations(preview: PortalPreview | null) {
  const evidence = preview?.plan.dependencies.find(
    (d) => d.name === "Sign-in destinations",
  )?.evidence;
  if (!evidence) return null;
  try {
    const value = z
      .object({
        app: z.url(),
        identity_provider: z.url(),
        addresses: z.array(z.string().max(45)).max(32),
      })
      .parse(JSON.parse(evidence));
    return {
      hosts: [...new Set([new URL(value.app).hostname, new URL(value.identity_provider).hostname])],
      addresses: value.addresses,
    };
  } catch {
    return null;
  }
}
export function PortalSetup({ home, router }: { home: string; router: string }) {
  const cache = useQueryClient();
  const key = ["network", home, "router", router, "portal"];
  const saved = useQuery({
    queryKey: homeWifiKey(home),
    queryFn: () => homeWebProtection.wifi(home),
    retry: false,
  });
  const selected = saved.data?.scope?.connection_id === router;
  const choices = useQuery({
    queryKey: [...key, "wifi", saved.data?.scope?.revision],
    queryFn: () => routerPortal.wifi(home, router),
    enabled: selected,
    retry: false,
  });
  const history = useQuery({
    queryKey: [...key, "history"],
    queryFn: () => routerPortal.history(home, router),
    retry: false,
  });
  const [wifi, setWifi] = useState("");
  const [preview, setPreview] = useState<PortalPreview | null>(null);
  const [last, setLast] = useState<{ id: string; operation: PortalOperation } | null>(null);
  const [approved, setApproved] = useState(false);
  const [restore, setRestore] = useState(false);
  const [needsCheck, setNeedsCheck] = useState(false);
  const requests = useRef(new Map<string, string>());
  const selectedWifi =
    choices.data?.wifi.find((item) => item.id === wifi) ??
    (choices.data?.wifi.length === 1 ? choices.data.wifi[0] : undefined);
  const now = useNow([preview?.plan.expires_at]);
  const review = useMutation({
    retry: false,
    mutationFn: () => {
      if (!selectedWifi || !choices.data) throw new Error("Choose Home Wi-Fi first.");
      return routerPortal.preview(home, router, {
        wifi_id: selectedWifi.id,
        expected_revision: choices.data.connection_revision,
        expected_scope_revision: choices.data.scope_revision,
      });
    },
    onSuccess: (value) => {
      setPreview(value);
      setApproved(false);
      setRestore(false);
      setNeedsCheck(false);
      setLast(null);
      void history.refetch();
    },
  });
  const read = useMutation({
    retry: false,
    mutationFn: (id: string) => routerPortal.read(home, router, id),
    onSuccess: (value) => {
      setPreview(value);
      setApproved(false);
      setRestore(false);
      setNeedsCheck(false);
      setLast(null);
    },
  });
  const change = useMutation({
    retry: false,
    mutationFn: (action: "apply" | "verify" | "rollback") => {
      if (!preview) throw new Error("Review the Wi-Fi change first.");
      const name = `${preview.id}:${action}`;
      const request = requests.current.get(name) ?? crypto.randomUUID();
      requests.current.set(name, request);
      return routerPortal.change(home, router, action, {
        plan_id: preview.id,
        request_id: request,
        approved: action !== "verify",
      });
    },
    onSuccess: (value, action) => {
      if (preview) {
        setLast({ id: preview.id, operation: value.operation });
        requests.current.delete(`${preview.id}:${action}`);
      }
      setNeedsCheck(["running", "uncertain"].includes(value.operation.state));
      setApproved(false);
      setRestore(false);
    },
    onError: (_error, action) => {
      if (action !== "verify") setNeedsCheck(true);
      setApproved(false);
      setRestore(false);
    },
    onSettled: () => {
      void cache.invalidateQueries({ queryKey: key });
    },
  });
  const latest = preview
    ? last?.id === preview.id
      ? last.operation
      : history.data?.plans.find((item) => item.id === preview.id)?.operation
    : null;
  const destinations = signinDestinations(preview);
  const busy = review.isPending || read.isPending || change.isPending;
  const checked = latest && !["running", "uncertain", "rejected"].includes(latest.state);
  const waiting = needsCheck || latest?.state === "running" || latest?.state === "uncertain";
  const current =
    preview?.scope_revision === saved.data?.scope?.revision &&
    preview?.connection_revision === choices.data?.connection_revision;
  const canApply =
    preview?.plan.disposition === "ready" &&
    current &&
    Date.parse(preview.plan.expires_at) > now &&
    !waiting;
  const error =
    review.error ?? read.error ?? change.error ?? choices.error ?? saved.error ?? history.error;
  return (
    <section
      id={`wifi-signin-${router}`}
      tabIndex={-1}
      aria-labelledby="portal-heading"
      className="space-y-4 border-t border-border pt-5"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 id="portal-heading" className="flex items-center gap-2 font-medium">
          <KeyRound className="size-5 text-muted-foreground" aria-hidden="true" />
          Family sign-in on Wi-Fi
        </h2>
        <Button
          variant="ghost"
          size="icon"
          aria-label="Refresh Wi-Fi sign-in"
          disabled={busy}
          onClick={() => {
            void saved.refetch();
            void history.refetch();
            if (selected) void choices.refetch();
          }}
        >
          <RefreshCw className="size-4" aria-hidden="true" />
        </Button>
      </div>
      {saved.isPending ? (
        <Spinner />
      ) : !selected ? (
        <p className="text-sm text-muted-foreground">Choose Home Wi-Fi on this router first.</p>
      ) : choices.isPending ? (
        <Spinner />
      ) : (
        <div className="max-w-lg space-y-3">
          {choices.data?.wifi.length === 1 ? (
            <p className="text-sm font-medium">{selectedWifi?.label}</p>
          ) : choices.data?.wifi.length ? (
            <select
              aria-label="Wi-Fi for family sign-in"
              className="h-10 w-full rounded-md border border-input bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring"
              value={wifi}
              disabled={busy}
              onChange={(event) => {
                setWifi(event.target.value);
                setPreview(null);
                setApproved(false);
              }}
            >
              <option value="">Choose Wi-Fi</option>
              {choices.data.wifi.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.label}
                </option>
              ))}
            </select>
          ) : (
            <p className="text-sm text-muted-foreground">
              No supported Wi-Fi found. Refresh its Home selection.
            </p>
          )}
          <Button
            variant="outline"
            disabled={!selectedWifi || busy}
            onClick={() => review.mutate()}
          >
            {review.isPending ? <Spinner /> : null}Review sign-in setup
          </Button>
        </div>
      )}
      {preview ? (
        <div className="space-y-4">
          <p className="break-words text-sm font-medium">{preview.plan.changes[1].proposed.name}</p>
          <dl className="space-y-2 text-sm">
            {preview.plan.identity.api_doc_version === "session-created-wifi-portal-v1" ? (
              <div className="flex flex-wrap items-center gap-2">
                <dt className="w-24 text-muted-foreground">Wi-Fi</dt>
                <dd className="inline-flex items-center gap-2">
                  Off
                  <ArrowRight className="size-4 text-muted-foreground" aria-label="changes to" />
                  On
                </dd>
              </div>
            ) : null}
            <div className="flex flex-wrap items-center gap-2">
              <dt className="w-24 text-muted-foreground">Sign-in required</dt>
              <dd className="inline-flex items-center gap-2">
                {preview.plan.changes[1].before.present.is_guest ? "On" : "Off"}
                <ArrowRight className="size-4 text-muted-foreground" aria-label="changes to" />
                On
              </dd>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <dt className="w-24 text-muted-foreground">Sign-in page</dt>
              <dd className="inline-flex items-center gap-2">
                {preview.plan.changes[0].before.present.auth === "custom"
                  ? "External portal"
                  : "Router"}
                <ArrowRight className="size-4 text-muted-foreground" aria-label="changes to" />
                Vantyr
              </dd>
            </div>
          </dl>
          {(["redirect_to_https", "redirect_https"] as const)
            .filter((flag) => preview.plan.changes[0].proposed[flag] === false)
            .map((flag) => (
              <p key={flag} className="flex flex-wrap items-center gap-2 text-sm">
                <span className="text-muted-foreground">
                  {flag === "redirect_https"
                    ? "Router HTTPS interception"
                    : "Router HTTPS redirect"}
                </span>
                On
                <ArrowRight className="size-4 text-muted-foreground" aria-label="changes to" />
                Off
              </p>
            ))}
          {preview.plan.changes[2] && destinations ? (
            <div className="space-y-2 text-sm">
              <p className="font-medium">Allowed before sign-in</p>
              <p className="break-words">{destinations.hosts.join(" / ")}</p>
              <p className="break-words text-xs text-muted-foreground">
                {destinations.addresses.join(" / ")}
              </p>
              <p className="text-xs text-muted-foreground">
                Access covers these server addresses, including services sharing them.
              </p>
            </div>
          ) : null}
          <ul className="grid gap-2 text-sm sm:grid-cols-2">
            {preview.plan.dependencies.map((item) => (
              <li key={item.name} className="flex items-center gap-2">
                {item.satisfied ? (
                  <Check className="size-4 shrink-0 text-primary" aria-label="Ready" />
                ) : (
                  <CircleAlert
                    className="size-4 shrink-0 text-muted-foreground"
                    aria-label="Needs attention"
                  />
                )}
                {dependencyLabels[item.name] ?? "Settings check"}
              </li>
            ))}
          </ul>
          {preview.plan.dependencies.some(
            (item) => item.name === "Family sign-in" && !item.satisfied,
          ) ? (
            <Link
              className="text-sm text-primary underline underline-offset-4"
              to="/network/household"
            >
              Finish family sign-in
            </Link>
          ) : null}
          <p className="text-xs text-muted-foreground">
            The portal destination is shared by this router location. Certificate approval stays on
            each phone.
          </p>
          <details className="text-sm">
            <summary className="cursor-pointer text-muted-foreground">Setup details</summary>
            <ul className="mt-3 space-y-2">
              {preview.plan.dependencies.map((item) => (
                <li key={item.name} className="break-words text-muted-foreground">
                  {item.name === "Prepared Wi-Fi ownership"
                    ? "Saved Wi-Fi settings match."
                    : item.evidence}
                </li>
              ))}
            </ul>
          </details>
          {latest ? (
            <p role="status" className="text-sm">
              {states[latest.state]}
            </p>
          ) : null}
          {canApply && !checked ? (
            <>
              <label className="flex items-center gap-2 text-sm">
                <Checkbox
                  checked={approved}
                  onCheckedChange={(value) => setApproved(value === true)}
                />
                {preview.plan.identity.api_doc_version === "session-created-wifi-portal-v1"
                  ? "Enable this Wi-Fi with family sign-in"
                  : "Use family sign-in on this Wi-Fi"}
              </label>
              <Button disabled={!approved || busy} onClick={() => change.mutate("apply")}>
                {change.isPending ? <Spinner /> : null}
                {preview.plan.identity.api_doc_version === "session-created-wifi-portal-v1"
                  ? "Enable Wi-Fi"
                  : "Apply sign-in setup"}
              </Button>
            </>
          ) : !latest && preview.plan.disposition !== "ready" ? (
            <p className="text-sm text-muted-foreground">
              Finish the checks above, then review again.
            </p>
          ) : !latest && !canApply ? (
            <p className="text-sm text-muted-foreground">
              Settings changed or this review expired. Review again.
            </p>
          ) : null}
          {!busy &&
          preview.plan.identity.api_doc_version === "session-created-wifi-portal-v1" &&
          saved.data?.scope?.network.creation_plan_id &&
          latest &&
          ["applied_verified", "already_applied"].includes(latest.state) ? (
            <WifiJoin
              key={`${saved.data.scope.network.creation_plan_id}:${saved.data.scope.revision}`}
              home={home}
              router={router}
              preparation={saved.data.scope.network.creation_plan_id}
              scopeRevision={saved.data.scope.revision}
            />
          ) : null}
          {latest || needsCheck ? (
            <div className="flex flex-wrap gap-2">
              <Button variant="outline" disabled={busy} onClick={() => change.mutate("verify")}>
                Check settings
              </Button>
              {latest ? (
                <Button variant="ghost" disabled={busy || waiting} onClick={() => setRestore(true)}>
                  Restore previous settings
                </Button>
              ) : null}
            </div>
          ) : null}
          {restore ? (
            <div className="space-y-2">
              <p className="text-sm">Restore the reviewed portal and this Wi-Fi’s guest setting?</p>
              <div className="flex flex-wrap gap-2">
                <Button
                  variant="destructive"
                  disabled={busy}
                  onClick={() => change.mutate("rollback")}
                >
                  Confirm restore
                </Button>
                <Button variant="ghost" disabled={busy} onClick={() => setRestore(false)}>
                  Cancel
                </Button>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
      {history.data?.plans.length ? (
        <details className="text-sm">
          <summary className="cursor-pointer text-muted-foreground">
            Previous sign-in changes
          </summary>
          <ul className="mt-2 space-y-1">
            {history.data.plans.map((item) => (
              <li key={item.id}>
                <Button
                  variant="ghost"
                  className="h-auto justify-start py-2 text-left"
                  disabled={busy}
                  onClick={() => read.mutate(item.id)}
                >
                  {new Date(item.created_at).toLocaleString()}
                  {item.operation ? ` / ${states[item.operation.state]}` : " / Preview"}
                </Button>
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </section>
  );
}
