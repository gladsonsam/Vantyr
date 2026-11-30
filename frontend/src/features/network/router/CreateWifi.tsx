import { useId, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, RefreshCw, Wifi, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { errorText } from "@/api/client";
import type { RouterConnection } from "@/api/endpoints/routers";
import { homeWebProtection, homeWifiKey } from "@/api/endpoints/homeWebProtection";
import {
  routerCreation,
  type CreationPreview,
  type NetworkDraft,
} from "@/api/endpoints/routerCreation";
import { useNow } from "../lib/useNow";

const field =
  "h-10 w-full rounded-lg border border-input bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring";
export function CreateWifi({
  home,
  router,
  onNeedDns,
}: {
  home: string;
  router: RouterConnection;
  onNeedDns: (site: string, network: string) => void;
}) {
  const id = useId();
  const cache = useQueryClient();
  const [open, setOpen] = useState(false);
  const [siteChoice, setSiteChoice] = useState("");
  const [networkChoice, setNetworkChoice] = useState<string | null>(null);
  const [name, setName] = useState("Family Wi-Fi");
  const [userGroup, setUserGroup] = useState("");
  const [wlanGroup, setWlanGroup] = useState("");
  const [apGroup, setApGroup] = useState("");
  const [edits, setEdits] = useState<Partial<NetworkDraft>>({});
  const [preview, setPreview] = useState<CreationPreview | null>(null);
  const [approved, setApproved] = useState(false);
  const [showAllSaved, setShowAllSaved] = useState(false);
  const requests = useRef(new Map<string, string>());
  const saved = useQuery({
    queryKey: homeWifiKey(home),
    queryFn: () => homeWebProtection.wifi(home),
  });
  const history = useQuery({
    queryKey: ["network", home, "router", router.id, "preparations"],
    queryFn: () => routerCreation.history(home, router.id),
    retry: false,
  });
  const sites = useQuery({
    queryKey: ["network", home, "router", router.id, "sites"],
    queryFn: () => api.networkRouterDiscover(home, router.id),
    enabled: open && router.site_allowlist.length > 1,
    retry: false,
  });
  const site = siteChoice || (router.site_allowlist.length === 1 ? router.site_allowlist[0] : "");
  const choices = useQuery({
    queryKey: ["network", home, "router", router.id, "creation-choices", site, router.revision],
    queryFn: () => routerCreation.choices(home, router.id, site, router.revision),
    enabled: open && Boolean(site),
    retry: false,
  });
  const options = choices.data;
  const savedNetwork =
    saved.data?.scope?.connection_id === router.id
      ? saved.data.scope.network.network_id
      : undefined;
  const network =
    networkChoice ??
    (options?.networks.some((n) => n.id === savedNetwork)
      ? `network:${savedNetwork}`
      : options?.networks.length === 1
        ? `network:${options.networks[0].id}`
        : options?.networks.length === 0
          ? "new"
          : "");
  const settings: NetworkDraft = {
    name: "Family",
    gateway_cidr: "",
    vlan_id: 0,
    dhcp_start: "",
    dhcp_end: "",
    ...options?.network_suggestion,
    ...edits,
  };
  const existingNetwork = options?.networks.find((n) => network === `network:${n.id}`);
  const only = (values: { id: string }[] | undefined) => (values?.length === 1 ? values[0].id : "");
  const user = userGroup || only(options?.user_groups);
  const wlan = wlanGroup || only(options?.wlan_groups);
  const ap = apGroup || only(options?.ap_groups);
  const refresh = () => {
    void history.refetch();
    void choices.refetch();
  };
  const continueToSignin = () => {
    setOpen(false);
    setPreview(null);
    setApproved(false);
    review.reset();
    prepare.reset();
    check.reset();
    requestAnimationFrame(() => {
      const heading = document.getElementById(`wifi-signin-${router.id}`);
      heading?.scrollIntoView({
        block: "start",
        behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth",
      });
      heading?.focus({ preventScroll: true });
    });
  };
  const select = useMutation({
    retry: false,
    mutationFn: (plan: string) => {
      if (!saved.isSuccess) throw new Error("Refresh Home Wi-Fi first.");
      return routerCreation.select(
        home,
        router.id,
        plan,
        router.revision,
        saved.data.scope?.revision ?? 0,
      );
    },
    onSuccess: (value) => {
      cache.setQueryData(homeWifiKey(home), value);
      continueToSignin();
    },
    onError: () => {
      void saved.refetch();
    },
  });
  const review = useMutation({
    retry: false,
    mutationFn: () => {
      if (!options || !site || !network || !user || !wlan || !ap)
        throw new Error("Choose a network and Wi-Fi coverage.");
      if (!name.trim() || new TextEncoder().encode(name).length > 32)
        throw new Error("Use a Wi-Fi name of up to 32 bytes.");
      return routerCreation.preview(home, router.id, site, options.connection_revision, {
        network:
          network === "new"
            ? { mode: "new", settings }
            : { mode: "existing", network_id: network.slice(8) },
        wifi: { name, user_group_id: user, wlan_group_id: wlan, ap_group_ids: [ap] },
      });
    },
    onSuccess: (value) => {
      setPreview(value);
      setApproved(false);
    },
  });
  const prepare = useMutation({
    retry: false,
    mutationFn: () => {
      if (!preview || !approved) throw new Error("Review and confirm this Wi-Fi first.");
      const request = requests.current.get(preview.plan_id) ?? crypto.randomUUID();
      requests.current.set(preview.plan_id, request);
      return routerCreation.prepare(home, router.id, preview.plan_id, request);
    },
    onSuccess: (value) => {
      requests.current.delete(value.plan_id);
      setApproved(false);
      if (value.stage === "prepared") select.mutate(value.plan_id);
    },
    onSettled: refresh,
  });
  const check = useMutation({
    retry: false,
    mutationFn: (plan: string) => routerCreation.check(home, router.id, plan),
    onSuccess: () => prepare.reset(),
    onSettled: refresh,
  });
  const busy = review.isPending || prepare.isPending || select.isPending || check.isPending;
  const now = useNow([preview?.plan.expires_at]);
  const error = review.error ?? prepare.error ?? select.error ?? check.error ?? choices.error;
  const allPending =
    history.data?.preparations.filter((p) => !["preview", "recovered"].includes(p.stage)) ?? [];
  const pending = showAllSaved ? allPending : allPending.slice(0, 5);
  const edit = (change: () => void) => {
    setPreview(null);
    setApproved(false);
    review.reset();
    change();
  };
  return (
    <section className="space-y-3 border-t border-border pt-4" aria-label="Create Wi-Fi">
      <Button
        variant="outline"
        disabled={busy}
        onClick={() => {
          setOpen(!open);
          setPreview(null);
          setApproved(false);
        }}
      >
        {open ? (
          <X className="size-4" aria-hidden="true" />
        ) : (
          <Wifi className="size-4" aria-hidden="true" />
        )}
        {open ? "Close Wi-Fi setup" : "Create Wi-Fi"}
      </Button>
      {open ? (
        <form
          className="max-w-lg space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            review.mutate();
          }}
        >
          {router.site_allowlist.length !== 1 ? (
            <label className="block space-y-1 text-sm">
              Router location
              <select
                className={field}
                value={site}
                disabled={busy}
                onChange={(e) =>
                  edit(() => {
                    setSiteChoice(e.target.value);
                    setNetworkChoice(null);
                    setEdits({});
                    setUserGroup("");
                    setWlanGroup("");
                    setApGroup("");
                  })
                }
              >
                <option value="">Choose location</option>
                {sites.data?.sites
                  .filter((s) => router.site_allowlist.includes(s.id))
                  .map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.name}
                    </option>
                  ))}
              </select>
            </label>
          ) : null}
          {choices.isFetching ? <Spinner /> : null}
          {options ? (
            <>
              <label htmlFor={`${id}-name`} className="block space-y-1 text-sm">
                Wi-Fi name
                <input
                  id={`${id}-name`}
                  className={field}
                  autoComplete="off"
                  value={name}
                  maxLength={32}
                  disabled={busy}
                  onChange={(e) => edit(() => setName(e.target.value))}
                />
              </label>
              <label className="block space-y-1 text-sm">
                Network
                <select
                  className={field}
                  value={network}
                  disabled={busy}
                  onChange={(e) => edit(() => setNetworkChoice(e.target.value))}
                >
                  <option value="" disabled>
                    Choose network
                  </option>
                  {options.networks.map((n) => (
                    <option key={n.id} value={`network:${n.id}`}>
                      {n.name}
                    </option>
                  ))}
                  <option value="new">New network</option>
                </select>
              </label>
              {(
                [
                  ["Coverage", options.ap_groups, ap, setApGroup],
                  ["Access profile", options.user_groups, user, setUserGroup],
                  ["Wi-Fi profile", options.wlan_groups, wlan, setWlanGroup],
                ] as const
              )
                .filter(([, groups]) => groups.length !== 1)
                .map(([label, groups, selected, change]) => (
                  <label key={label} className="block space-y-1 text-sm">
                    {label}
                    <select
                      className={field}
                      value={selected}
                      disabled={busy}
                      onChange={(e) => edit(() => change(e.target.value))}
                    >
                      <option value="">Choose {label.toLowerCase()}</option>
                      {groups.map((g) => (
                        <option key={g.id} value={g.id}>
                          {g.name}
                        </option>
                      ))}
                    </select>
                  </label>
                ))}
              {network === "new" ? (
                <details className="text-sm" open={!options.network_suggestion || undefined}>
                  <summary className="cursor-pointer text-muted-foreground">
                    Network settings
                  </summary>
                  <div className="mt-3 grid gap-3 sm:grid-cols-2">
                    {(
                      [
                        ["name", "Network name"],
                        ["gateway_cidr", "Router address / prefix"],
                        ["dhcp_start", "Address range from"],
                        ["dhcp_end", "Address range to"],
                      ] as const
                    ).map(([key, label]) => (
                      <label key={key} className="block space-y-1">
                        {label}
                        <input
                          className={field}
                          value={settings[key]}
                          disabled={busy}
                          onChange={(e) =>
                            edit(() => setEdits((old) => ({ ...old, [key]: e.target.value })))
                          }
                        />
                      </label>
                    ))}
                    <label className="block space-y-1">
                      VLAN
                      <input
                        className={field}
                        type="number"
                        min={2}
                        max={4094}
                        value={settings.vlan_id || ""}
                        disabled={busy}
                        onChange={(e) =>
                          edit(() =>
                            setEdits((old) => ({ ...old, vlan_id: Number(e.target.value) })),
                          )
                        }
                      />
                    </label>
                  </div>
                </details>
              ) : null}
              {existingNetwork?.dns_ready === false ? (
                <Button
                  type="button"
                  variant="outline"
                  disabled={busy}
                  onClick={() => onNeedDns(site, existingNetwork.id)}
                >
                  Connect DNS first
                </Button>
              ) : null}
              <Button
                type="submit"
                variant="outline"
                disabled={
                  busy || !network || !user || !wlan || !ap || existingNetwork?.dns_ready === false
                }
              >
                {review.isPending ? <Spinner /> : null}Review Wi-Fi
              </Button>
            </>
          ) : null}
          {preview ? (
            <div className="space-y-3 border-t border-border pt-4">
              <p className="break-words font-medium">{preview.plan.draft.wifi.name}</p>
              <p className="break-words text-sm">
                {preview.plan.draft.network.mode === "new"
                  ? `${preview.plan.draft.network.settings.name} / ${preview.plan.draft.network.settings.gateway_cidr} / VLAN ${preview.plan.draft.network.settings.vlan_id}`
                  : options?.networks.find(
                      (n) =>
                        n.id ===
                        (preview.plan.draft.network.mode === "existing"
                          ? preview.plan.draft.network.network_id
                          : ""),
                    )?.name}
              </p>
              <p className="text-sm text-muted-foreground">
                Family sign-in comes next. Wi-Fi starts off.
              </p>
              {preview.plan.draft.network.mode === "new" ? (
                <details className="text-sm">
                  <summary className="cursor-pointer text-muted-foreground">
                    Network changes
                  </summary>
                  <dl className="mt-2 space-y-1">
                    <div>
                      <dt className="inline text-muted-foreground">DHCP: </dt>
                      <dd className="inline">
                        {preview.plan.draft.network.settings.dhcp_start}–
                        {preview.plan.draft.network.settings.dhcp_end}
                      </dd>
                    </div>
                    <div>
                      <dt className="inline text-muted-foreground">DNS: </dt>
                      <dd className="inline">{preview.plan.dns_address}</dd>
                    </div>
                    <div>
                      <dt className="inline text-muted-foreground">IP mode: </dt>
                      <dd className="inline">IPv4</dd>
                    </div>
                  </dl>
                </details>
              ) : null}
              <label className="flex items-center gap-2 text-sm">
                <Checkbox
                  checked={approved}
                  disabled={busy}
                  onCheckedChange={(v) => setApproved(v === true)}
                />
                Use this as Home Wi-Fi
              </label>
              <Button
                type="button"
                disabled={busy || !approved || Date.parse(preview.plan.expires_at) <= now}
                onClick={() => prepare.mutate()}
              >
                {prepare.isPending || select.isPending ? (
                  <Spinner />
                ) : (
                  <Check className="size-4" aria-hidden="true" />
                )}
                Create Wi-Fi
              </Button>
            </div>
          ) : null}
        </form>
      ) : null}
      {pending.map((row) => (
        <div key={row.plan_id} className="flex flex-wrap items-center gap-3 text-sm">
          <Wifi className="size-4 text-muted-foreground" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <p className="break-words font-medium">{row.wifi_name}</p>
            <p className="text-muted-foreground">
              {row.stage === "prepared" ? "Prepared" : "Needs a check"}
            </p>
          </div>
          {row.stage === "prepared" ? (
            <Button
              size="sm"
              variant="outline"
              disabled={busy || !saved.isSuccess}
              onClick={() => {
                if (saved.data?.scope?.network.creation_plan_id === row.plan_id) continueToSignin();
                else select.mutate(row.plan_id);
              }}
            >
              Continue
            </Button>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            disabled={busy}
            onClick={() => check.mutate(row.plan_id)}
          >
            <RefreshCw className="size-4" aria-hidden="true" />
            Check
          </Button>
        </div>
      ))}
      {allPending.length > 5 ? (
        <Button variant="ghost" onClick={() => setShowAllSaved(!showAllSaved)}>
          {showAllSaved ? "Show fewer" : `Show ${allPending.length - 5} more`}
        </Button>
      ) : null}
      {history.isError ? (
        <Button variant="ghost" onClick={() => void history.refetch()}>
          Retry saved Wi-Fi
        </Button>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
    </section>
  );
}
