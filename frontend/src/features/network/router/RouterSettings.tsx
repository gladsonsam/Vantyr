import { useId, useRef, useState } from "react";
import {
  useMutation,
  useQuery,
  useQueryClient,
  type UseMutationResult,
  type UseQueryResult,
} from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { ArrowRight, ChevronRight, RefreshCw, Undo2 } from "lucide-react";
import type {
  RouterClient,
  RouterConnection,
  RouterNetwork,
  RouterOperation,
  RouterPreview,
  RouterSite,
} from "@/api/endpoints/routers";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard } from "@/components/common/SectionCard";
import { ConfirmActionDialog } from "@/features/rules/components/ConfirmActionDialog";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { cn } from "@/lib/utils";
import { ChangeRouterLogin } from "./ChangeRouterLogin";
import { loginRefused } from "./routerLogin";
import { TimeAgo } from "../components/TimeAgo";
import { useNow } from "../lib/useNow";
import { api, errorText } from "@/api";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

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
  applied_verified: "DNS changed",
  already_applied: "DNS already set",
  restored_verified: "Previous DNS restored",
  already_restored: "Previous DNS already set",
  uncertain: "Check the router’s settings",
  rejected: "Change not applied",
};

const RECENT_CHANGES = 5;

function operationTone(state: RouterOperation["state"]): string {
  if (state === "uncertain") return "text-warning";
  if (state === "rejected") return "text-destructive";
  return state === "running" ? "text-muted-foreground" : "text-success";
}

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
  const [loginOpen, setLoginOpen] = useState(false);
  const requestIds = useRef(new Map<string, string>());
  const discovery = useQuery({
    queryKey: [...key, "discovery"],
    queryFn: () => api.networkRouterDiscover(home, router.id),
    retry: false,
    refetchOnWindowFocus: false,
  });
  const selected = router.site_allowlist.includes(site);
  const networks = useQuery({
    queryKey: [...key, site, "networks"],
    queryFn: () => api.networkRouterNetworks(home, router.id, site),
    enabled: selected && discovery.isSuccess,
    retry: false,
    refetchOnWindowFocus: false,
  });
  const observed = useQuery({
    queryKey: [...key, site, "clients"],
    queryFn: () => api.networkRouterClients(home, router.id, site),
    enabled: selected && discovery.isSuccess && networks.isSuccess,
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
    onError: () => setRestore(false),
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
  // The notice offers the change itself when the console refused the login.
  const refused = discovery.isError && loginRefused(discovery.error);
  return (
    <div
      id={`router-dns-${router.id}`}
      tabIndex={-1}
      role="region"
      aria-label="DNS setup"
      className="space-y-6"
    >
      {refused ? (
        <ActionNotice
          title="Vantyr can’t sign in to the router"
          action={<Button onClick={() => setLoginOpen(true)}>Change login</Button>}
        >
          The saved login was refused.
        </ActionNotice>
      ) : discovery.isError ? (
        <ActionNotice
          title="Couldn’t reach the router"
          action={<RetryButton pending={discovery.isFetching} onClick={() => void refresh()} />}
        >
          {errorText(discovery.error)}
        </ActionNotice>
      ) : null}
      {error ? <ActionNotice title="That didn’t work">{errorText(error)}</ActionNotice> : null}
      <SectionCard
        rows
        title={router.label}
        action={
          <div className="flex items-center gap-1">
            {refused ? null : (
              <Button variant="ghost" size="sm" onClick={() => setLoginOpen(true)}>
                Change login
              </Button>
            )}
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={discovery.isFetching}
              onClick={() => void refresh()}
              aria-label="Refresh router"
            >
              <RefreshCw className={cn(discovery.isFetching && "animate-spin")} />
            </Button>
          </div>
        }
      >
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
        {selected ? <RouterDevicesRow observed={observed} /> : null}
      </SectionCard>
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
      <RouterChangeHistory history={history} selectPlan={selectPlan} />
      <ChangeRouterLogin home={home} router={router} open={loginOpen} onOpenChange={setLoginOpen} />
    </div>
  );
}

function RouterDevicesRow({
  observed,
}: {
  observed: import("@tanstack/react-query").UseQueryResult<{ clients: RouterClient[] }, Error>;
}) {
  if (observed.isError)
    return (
      <SettingsRow label="Devices" layout="switch" error="Couldn’t read the router’s devices">
        <RetryButton pending={observed.isFetching} onClick={() => void observed.refetch()} />
      </SettingsRow>
    );
  if (!observed.isSuccess) return null;
  return (
    <SettingsRow label="Devices" layout="switch">
      <Button
        variant="ghost"
        size="sm"
        nativeButton={false}
        render={<Link to="/network/clients" />}
      >
        {observed.data.clients?.length ?? 0} connected
        <ChevronRight aria-hidden="true" />
      </Button>
    </SettingsRow>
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
  if (!preview) return null;
  return (
    <SectionCard
      title="DNS change"
      help="Devices may need to reconnect before they use the new DNS."
      bodyClassName="space-y-4"
    >
      <div className="divide-y divide-border/50">
        {preview.plan.changes.map((item) => (
          <div
            key={item.field_path}
            className="grid gap-x-4 gap-y-1 py-3 text-sm first:pt-0 sm:grid-cols-[5rem_1fr_auto_1fr]"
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
        <p role="status" className={cn("text-sm font-medium", operationTone(latest.state))}>
          {operationLabel[latest.state]}
        </p>
      ) : null}
      <RouterPlanApproval
        preview={preview}
        waiting={waiting}
        now={now}
        approved={approved}
        setApproved={setApproved}
        change={change}
      />
      {preview.plan.manual_steps.length ? (
        <ul className="list-disc space-y-1.5 pl-5 text-sm">
          {preview.plan.manual_steps.map((step) => (
            <li key={step}>{step}</li>
          ))}
        </ul>
      ) : null}
      <RouterPlanRecovery
        latest={latest}
        change={change}
        waiting={waiting}
        setRestore={setRestore}
        review={review}
        preview={preview}
      />
      <ConfirmActionDialog
        open={restore}
        pending={change.isPending}
        title="Restore the previous DNS?"
        confirmLabel="Restore"
        onClose={() => setRestore(false)}
        onConfirm={() => change.mutate("rollback")}
      />
    </SectionCard>
  );
}

type RouterQuery<T> = UseQueryResult<T, Error>;

interface RouterChoiceProps {
  id: string;
  discovery: RouterQuery<{ sites: RouterSite[] }>;
  /** The chosen location is the one this router is set to use. */
  selected: boolean;
  site: string;
  setSite: (site: string) => void;
  chooseSite: UseMutationResult<{ connection: RouterConnection }, Error, void>;
  networks: RouterQuery<{ networks: RouterNetwork[] }>;
  network: string;
  setNetwork: (network: string) => void;
  setPreview: (value: RouterPreview | null) => void;
  review: UseMutationResult<
    RouterPreview,
    Error,
    { site_id: string; network_id: string } | undefined
  >;
}

function RouterNetworkSelector(props: RouterChoiceProps) {
  const sites = props.discovery.data?.sites ?? [];
  return (
    <>
      {sites.length !== 1 || !props.selected ? <SiteRow {...props} sites={sites} /> : null}
      {props.selected ? <NetworkRow {...props} /> : null}
    </>
  );
}

function SiteRow({
  id,
  sites,
  site,
  selected,
  setSite,
  setNetwork,
  setPreview,
  chooseSite,
}: RouterChoiceProps & { sites: RouterSite[] }) {
  return (
    <SettingsRow label="Location" htmlFor={`${id}-site`}>
      <div className="flex w-full flex-wrap items-center gap-2">
        <Select
          value={site || null}
          onValueChange={(value) => {
            setSite(value ?? "");
            setNetwork("");
            setPreview(null);
          }}
        >
          <SelectTrigger id={`${id}-site`} className="min-w-0 flex-1">
            <SelectValue placeholder="Choose a location" />
          </SelectTrigger>
          <SelectContent>
            {sites.map((item) => (
              <SelectItem key={item.id} value={item.id}>
                {item.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {!selected && site ? (
          <Button onClick={() => chooseSite.mutate()} disabled={chooseSite.isPending}>
            {chooseSite.isPending ? <Spinner /> : null}Use
          </Button>
        ) : null}
      </div>
    </SettingsRow>
  );
}

function NetworkRow({ id, networks, network, setNetwork, setPreview, review }: RouterChoiceProps) {
  return (
    <SettingsRow
      label="Send a network’s DNS to Vantyr"
      htmlFor={`${id}-network`}
      error={networks.isError ? errorText(networks.error) : undefined}
    >
      <div className="flex w-full flex-wrap items-center gap-2">
        <Select
          value={network || null}
          disabled={networks.isPending}
          onValueChange={(value) => {
            setNetwork(value ?? "");
            setPreview(null);
          }}
        >
          <SelectTrigger id={`${id}-network`} className="min-w-0 flex-1">
            <SelectValue placeholder="Choose a network" />
          </SelectTrigger>
          <SelectContent>
            {networks.data?.networks?.map((item) => (
              <SelectItem key={item.id} value={item.id} disabled={!item.enabled}>
                {item.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {network ? (
          <Button variant="outline" disabled={review.isPending} onClick={() => review.mutate()}>
            {review.isPending ? <Spinner /> : null}Review
          </Button>
        ) : null}
      </div>
    </SettingsRow>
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
          {change.isPending ? <Spinner /> : null}Apply
        </Button>
      </>
    );
  if (preview.plan.disposition !== "ready")
    return <p className="text-sm text-warning">Change this on the router yourself.</p>;
  if (!waiting)
    return (
      <p className="text-sm text-muted-foreground">
        This preview expired. Review the network again.
      </p>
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
  const [all, setAll] = useState(false);
  const plans = history.data?.plans ?? [];
  if (!plans.length) return null;
  return (
    <SectionCard
      rows
      title="Previous changes"
      action={
        plans.length > RECENT_CHANGES ? (
          <Button variant="ghost" size="sm" onClick={() => setAll(!all)}>
            {all ? "Show fewer" : `Show all ${plans.length}`}
          </Button>
        ) : null
      }
    >
      {plans.slice(0, all ? undefined : RECENT_CHANGES).map((plan) => (
        <button
          type="button"
          key={plan.id}
          onClick={() => selectPlan(plan.id)}
          className="flex w-full items-center justify-between gap-3 px-5 py-3 text-left text-sm outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
        >
          <span
            className={cn("font-medium", plan.operation && operationTone(plan.operation.state))}
          >
            {plan.operation ? operationLabel[plan.operation.state] : "Not applied"}
          </span>
          <span className="text-muted-foreground">
            <TimeAgo iso={plan.created_at} />
          </span>
        </button>
      ))}
    </SectionCard>
  );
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
