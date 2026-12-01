import { useId, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, RefreshCw, Router, Undo2 } from "lucide-react";
import type { RouterConnection, RouterOperation, RouterPreview } from "@/api/endpoints/routers";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Label } from "@vantyr/ui/components/label";
import { useNow } from "../lib/useNow";
import { RouterDevices } from "./RouterDevices";
import { api, errorText } from "@/api";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

const selectClass =
  "h-10 w-full rounded-md border border-input bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring";
function dnsValue(value: unknown): string {
  if (value === "absent" || value === null || value === undefined) return "Automatic";
  if (Array.isArray(value)) return value.length ? value.join(", ") : "Automatic";
  if (typeof value === "object" && "present" in value) return dnsValue(value.present);
  if (typeof value === "object" && "dhcpd_dns_enabled" in value) {
    const group = value as Record<string, unknown>;
    if (group.dhcpd_dns_enabled === false) return "Automatic";
    const addresses = [1, 2, 3, 4]
      .map((i) => group[`dhcpd_dns_${i}`])
      .filter((ip): ip is string => typeof ip === "string" && !!ip);
    return addresses.length ? addresses.join(", ") : "Not recorded";
  }
  return "Not recorded";
}

const operationLabel: Record<RouterOperation["state"], string> = {
  running: "Checking router…",
  applied_verified: "Router settings saved",
  already_applied: "Router settings match",
  restored_verified: "Previous DNS restored",
  already_restored: "Previous DNS matches",
  uncertain: "Router change needs a check",
  rejected: "Change not applied",
};

export function RouterSettings({
  home,
  router,
  initialSelection,
}: {
  home: string;
  router: RouterConnection;
  initialSelection?: { site: string; network: string };
}) {
  const client = useQueryClient();
  const key = ["network", home, "router", router.id];
  const [site, setSite] = useState(() => initialRouterSite(router, initialSelection));
  const [network, setNetwork] = useState(() => initialSelection?.network ?? "");
  const [createdPreview, setCreatedPreview] = useState<RouterPreview | null>(null);
  const [readPlanId, setReadPlanId] = useState<string | null>(null);
  function setPreview(value: RouterPreview | null) {
    setReadPlanId(null);
    setCreatedPreview(value);
  }
  const [approved, setApproved] = useState(false);
  const [restore, setRestore] = useState(false);
  const requestIds = useRef(new Map<string, string>());
  const discovery = useQuery({
    queryKey: [...key, "discovery"],
    queryFn: () => api.networkRouterDiscover(home, router.id),
    retry: false,
    refetchOnWindowFocus: false,
  });
  const selected = site && router.site_allowlist.includes(site);
  const networks = useQuery({
    queryKey: [...key, site, "networks"],
    queryFn: () => api.networkRouterNetworks(home, router.id, site),
    enabled: !!selected && discovery.isSuccess,
    retry: false,
    refetchOnWindowFocus: false,
  });
  const observed = useQuery({
    queryKey: [...key, site, "clients"],
    queryFn: () => api.networkRouterClients(home, router.id, site),
    enabled: !!selected && discovery.isSuccess && networks.isSuccess,
    retry: false,
    refetchOnWindowFocus: false,
  });
  const history = useQuery({
    queryKey: [...key, "history"],
    queryFn: () => api.networkRouterHistory(home, router.id),
    retry: false,
  });
  const chooseSite = useMutation({
    mutationFn: () =>
      api.networkRouterSelectSite(home, router.id, {
        expected_revision: router.revision,
        site_ids: [site],
      }),
    onSuccess: () => client.invalidateQueries({ queryKey: ["network", home] }),
  });
  const review = useMutation({
    mutationFn: (selection?: { site_id: string; network_id: string }) =>
      api.networkRouterPreview(home, router.id, {
        expected_revision: router.revision,
        site_id: selection?.site_id ?? site,
        network_id: selection?.network_id ?? network,
      }),
    onSuccess: (value) => {
      setPreview(value);
      setApproved(false);
      setRestore(false);
      void history.refetch();
    },
  });
  const readPlan = useQuery({
    queryKey: [...key, "plan", readPlanId],
    queryFn: () => api.networkRouterPlan(home, router.id, readPlanId!),
    enabled: readPlanId !== null,
    retry: false,
    gcTime: 0,
    refetchOnWindowFocus: false,
  });
  const preview = readPlanId ? (readPlan.data ?? null) : createdPreview;
  function selectPlan(id: string) {
    setReadPlanId(id);
    setApproved(false);
    setRestore(false);
    if (readPlanId === id) void readPlan.refetch();
  }
  const change = useMutation({
    retry: false,
    mutationFn: (action: "apply" | "verify" | "rollback") => {
      if (!preview) throw new Error("Review a network change first.");
      const id = `${preview.id}:${action}`;
      const requestId = requestIds.current.get(id) ?? crypto.randomUUID();
      requestIds.current.set(id, requestId);
      return api.networkRouterChange(home, router.id, action, {
        plan_id: preview.id,
        request_id: requestId,
        approved: action !== "verify",
      });
    },
    onSuccess: (result, action) => {
      if (preview) requestIds.current.delete(`${preview.id}:${action}`);
      if (
        preview &&
        ["already_applied", "already_restored", "restored_verified"].includes(
          result.operation.state,
        )
      ) {
        for (const key of requestIds.current.keys())
          if (key.startsWith(`${preview.id}:`)) requestIds.current.delete(key);
      }
      setApproved(false);
      setRestore(false);
    },
    onSettled: async () => {
      await client.invalidateQueries({ queryKey: key });
      await client.invalidateQueries({
        queryKey: ["network", home, "router", router.id, "creation-choices"],
      });
    },
  });
  const latest = history.data?.plans?.find((plan) => plan.id === preview?.id)?.operation ?? null;
  const waiting = latest?.state === "uncertain" || latest?.state === "running";
  const error = [chooseSite.error, review.error, readPlan.error, change.error, history.error].find(
    (value) => value != null,
  );
  const now = useNow([preview?.plan.expires_at]);
  const refresh = async () => {
    // Each read opens a short-lived console login. Keep one page's sign-ins
    // sequential; discovery, networks and clients must not race one another.
    const found = await discovery.refetch({ cancelRefetch: false });
    if (selected && found.isSuccess) {
      const listed = await networks.refetch({ cancelRefetch: false });
      if (listed.isSuccess) await observed.refetch({ cancelRefetch: false });
    }
    void history.refetch();
  };
  const id = useId();
  return (
    <div
      id={`router-dns-${router.id}`}
      tabIndex={-1}
      role="region"
      aria-label="DNS setup"
      className="space-y-8"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-3">
          <Router className="size-5 shrink-0" aria-hidden="true" />
          <span className="truncate font-medium">{router.label}</span>
        </div>
        <Button variant="ghost" size="sm" onClick={refresh} aria-label="Refresh router">
          <RefreshCw className="size-4" />
        </Button>
      </div>
      {discovery.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(discovery.error)}
        </p>
      ) : null}
      <RouterNetworkSelector
        discovery={discovery}
        selected={selected}
        id={id}
        site={site}
        setSite={setSite}
        setNetwork={setNetwork}
        setPreview={setPreview}
        chooseSite={chooseSite}
        network={network}
        networks={networks}
        review={review}
      />
      {
        <RouterPlanReview
          preview={preview}
          latest={latest}
          waiting={waiting}
          now={now}
          approved={approved}
          setApproved={setApproved}
          change={change}
          setRestore={setRestore}
          review={review}
          restore={restore}
        />
      }
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
      {<RouterChangeHistory history={history} selectPlan={selectPlan} />}
      {selected && observed.isSuccess ? (
        <RouterDevices home={home} clients={observed.data.clients ?? []} />
      ) : null}
      {observed.isError ? (
        <p className="text-sm text-muted-foreground">
          Device discovery unavailable.{" "}
          <button type="button" className="underline" onClick={() => void observed.refetch()}>
            Retry
          </button>
        </p>
      ) : null}
    </div>
  );
}

function RouterPlanReview({
  preview,
  latest,
  waiting,
  now,
  approved,
  setApproved,
  change,
  setRestore,
  review,
  restore,
}: {
  preview: RouterPreview | null;
  latest: RouterOperation | null;
  waiting: boolean;
  now: number;
  approved: boolean;
  setApproved: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  change: import("@tanstack/react-query").UseMutationResult<
    { operation: RouterOperation },
    Error,
    "apply" | "verify" | "rollback",
    unknown
  >;
  setRestore: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  review: import("@tanstack/react-query").UseMutationResult<
    RouterPreview,
    Error,
    { site_id: string; network_id: string } | undefined,
    unknown
  >;
  restore: boolean;
}) {
  if (preview)
    return (
      <section className="space-y-4 border-t border-border pt-6">
        <h2 className="text-base font-medium">DNS change</h2>
        <div className="divide-y divide-border">
          {preview.plan.changes.map((item) => (
            <div
              key={item.field_path}
              className="grid gap-2 py-3 text-sm sm:grid-cols-[5rem_1fr_auto_1fr]"
            >
              <span className="text-muted-foreground">
                {item.field_path.startsWith("ipv6") ? "IPv6 DNS" : "DNS"}
              </span>
              <span className="break-all tabular-nums">{dnsValue(item.before)}</span>
              <ArrowRight
                className="size-4 self-center text-muted-foreground"
                aria-label="changes to"
              />
              <span className="break-all font-medium tabular-nums">{dnsValue(item.proposed)}</span>
            </div>
          ))}
        </div>
        {latest ? (
          <p role="status" className="text-sm">
            {operationLabel[latest.state]}
          </p>
        ) : null}
        {
          <RouterPlanApproval
            preview={preview}
            waiting={waiting}
            now={now}
            approved={approved}
            setApproved={setApproved}
            change={change}
          />
        }
        {preview.plan.manual_steps.length ? (
          <details className="text-sm">
            <summary className="cursor-pointer text-muted-foreground">Setup details</summary>
            <ul className="mt-3 list-disc space-y-2 pl-5 text-muted-foreground">
              {preview.plan.manual_steps.map((step) => (
                <li key={step}>{step}</li>
              ))}
            </ul>
          </details>
        ) : null}
        {
          <RouterPlanRecovery
            latest={latest}
            change={change}
            waiting={waiting}
            setRestore={setRestore}
            review={review}
            preview={preview}
          />
        }
        {restore ? (
          <div className="flex flex-wrap items-center gap-3 text-sm">
            <span>Restore the DNS settings shown on the left?</span>
            <Button
              variant="outline"
              disabled={change.isPending}
              onClick={() => change.mutate("rollback")}
            >
              Confirm restore
            </Button>
            <Button variant="ghost" disabled={change.isPending} onClick={() => setRestore(false)}>
              Cancel
            </Button>
          </div>
        ) : null}
        <p className="text-xs text-muted-foreground">
          This checks router settings. Devices may need to reconnect before they use the new DNS.
        </p>
      </section>
    );
  return null;
}

function RouterNetworkSelector({
  discovery,
  selected,
  id,
  site,
  setSite,
  setNetwork,
  setPreview,
  chooseSite,
  network,
  networks,
  review,
}: {
  discovery: import("@tanstack/react-query").UseQueryResult<
    { sites: import("@/api/endpoints/routers").RouterSite[] },
    Error
  >;
  selected: boolean | "";
  id: string;
  site: string;
  setSite: import("react").Dispatch<import("react").SetStateAction<string>>;
  setNetwork: import("react").Dispatch<import("react").SetStateAction<string>>;
  setPreview: (value: RouterPreview | null) => void;
  chooseSite: import("@tanstack/react-query").UseMutationResult<
    { connection: RouterConnection },
    Error,
    void,
    unknown
  >;
  network: string;
  networks: import("@tanstack/react-query").UseQueryResult<
    { networks: import("@/api/endpoints/routers").RouterNetwork[] },
    Error
  >;
  review: import("@tanstack/react-query").UseMutationResult<
    RouterPreview,
    Error,
    { site_id: string; network_id: string } | undefined,
    unknown
  >;
}) {
  return (
    <div className="max-w-lg space-y-4">
      {discovery.data?.sites?.length !== 1 || !selected ? (
        <div className="space-y-2">
          <Label htmlFor={`${id}-site`}>Location</Label>
          <select
            id={`${id}-site`}
            className={selectClass}
            value={site}
            onChange={(event) => {
              setSite(event.target.value);
              setNetwork("");
              setPreview(null);
            }}
          >
            <option value="">Choose a location</option>
            {discovery.data?.sites?.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name}
              </option>
            ))}
          </select>
        </div>
      ) : null}
      {!selected && site ? (
        <Button onClick={() => chooseSite.mutate()} disabled={chooseSite.isPending}>
          {chooseSite.isPending ? <Spinner /> : null}Use this location
        </Button>
      ) : null}
      {selected ? (
        <>
          <div className="space-y-2">
            <Label htmlFor={`${id}-network`}>Network</Label>
            <select
              id={`${id}-network`}
              className={selectClass}
              value={network}
              disabled={networks.isPending}
              onChange={(event) => {
                setNetwork(event.target.value);
                setPreview(null);
              }}
            >
              <option value="">Choose a network</option>
              {networks.data?.networks?.map((item) => (
                <option key={item.id} value={item.id} disabled={!item.enabled}>
                  {item.name}
                </option>
              ))}
            </select>
          </div>
          <Button
            variant="outline"
            disabled={!network || review.isPending}
            onClick={() => review.mutate()}
          >
            {review.isPending ? <Spinner /> : null}Review DNS change
          </Button>
        </>
      ) : null}
      {networks.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(networks.error)}
        </p>
      ) : null}
    </div>
  );
}

function initialRouterSite(
  router: RouterConnection,
  selection: { site: string; network: string } | undefined,
) {
  return selection?.site ?? router.site_allowlist[0] ?? "";
}

function RouterPlanApproval({
  preview,
  waiting,
  now,
  approved,
  setApproved,
  change,
}: {
  preview: RouterPreview;
  waiting: boolean;
  now: number;
  approved: boolean;
  setApproved: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  change: import("@tanstack/react-query").UseMutationResult<
    { operation: RouterOperation },
    Error,
    "apply" | "verify" | "rollback",
    unknown
  >;
}) {
  if (preview.plan.disposition === "ready" && !waiting && Date.parse(preview.plan.expires_at) > now)
    return (
      <>
        <label className="flex items-center gap-2 text-sm">
          <Checkbox checked={approved} onCheckedChange={(value) => setApproved(value === true)} />
          Use Vantyr DNS for this network
        </label>
        <Button disabled={!approved || change.isPending} onClick={() => change.mutate("apply")}>
          {change.isPending ? <Spinner /> : null}Apply DNS change
        </Button>
      </>
    );
  if (preview.plan.disposition !== "ready")
    return (
      <p className="text-sm text-muted-foreground">This network needs an additional setup step.</p>
    );
  if (!waiting)
    return (
      <p className="text-sm text-muted-foreground">Preview expired. Review the network again.</p>
    );
  return null;
}

function RouterChangeHistory({
  history,
  selectPlan,
}: {
  history: import("@tanstack/react-query").UseQueryResult<
    { plans: import("@/api/endpoints/routers").RouterPlanHistory[] },
    Error
  >;
  selectPlan: (id: string) => void;
}) {
  if (history.data?.plans?.length)
    return (
      <details className="text-sm">
        <summary className="cursor-pointer text-muted-foreground">Previous changes</summary>
        <div className="mt-3 divide-y divide-border">
          {history.data.plans.map((plan) => (
            <button
              type="button"
              key={plan.id}
              onClick={() => selectPlan(plan.id)}
              className="flex w-full items-center justify-between gap-3 py-3 text-left hover:text-primary focus-visible:outline-2 focus-visible:outline-ring"
            >
              <span>{new Date(plan.created_at).toLocaleString()}</span>
              <span>{plan.operation ? operationLabel[plan.operation.state] : "Preview"}</span>
            </button>
          ))}
        </div>
      </details>
    );
  return null;
}

function RouterPlanRecovery({
  latest,
  change,
  waiting,
  setRestore,
  review,
  preview,
}: {
  latest: RouterOperation | null;
  change: import("@tanstack/react-query").UseMutationResult<
    { operation: RouterOperation },
    Error,
    "apply" | "verify" | "rollback",
    unknown
  >;
  waiting: boolean;
  setRestore: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  review: import("@tanstack/react-query").UseMutationResult<
    RouterPreview,
    Error,
    { site_id: string; network_id: string } | undefined,
    unknown
  >;
  preview: RouterPreview;
}) {
  if (latest)
    return (
      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="outline"
          disabled={change.isPending}
          onClick={() => change.mutate("verify")}
        >
          <RefreshCw className="size-4" />
          Check settings
        </Button>
        {!waiting ? (
          <Button variant="ghost" disabled={change.isPending} onClick={() => setRestore(true)}>
            <Undo2 className="size-4" />
            Restore previous DNS
          </Button>
        ) : latest.state === "uncertain" ? (
          <Button
            variant="outline"
            disabled={change.isPending || review.isPending}
            onClick={() =>
              review.mutate({
                site_id: preview.plan.identity.site_id,
                network_id: preview.plan.selected_network_ids[0],
              })
            }
          >
            Review current settings
          </Button>
        ) : null}
      </div>
    );
  return null;
}
