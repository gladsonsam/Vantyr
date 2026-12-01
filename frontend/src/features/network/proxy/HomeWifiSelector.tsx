import { useId, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Wifi } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { errorText } from "@/api/client";
import { homeWebProtection, homeWifiKey } from "@/api/endpoints/homeWebProtection";
import { HelpTip } from "@/components/common/HelpTip";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";

const field =
  "h-10 w-full rounded-lg border border-input bg-background px-3 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring";

export function HomeWifiSelector({ home }: { home: string }) {
  const id = useId();
  const cache = useQueryClient();
  const saved = useQuery({
    queryKey: homeWifiKey(home),
    queryFn: () => homeWebProtection.wifi(home),
  });
  const [editing, setEditing] = useState(false);
  const [routerId, setRouterId] = useState("");
  const [siteId, setSiteId] = useState("");
  const [networkId, setNetworkId] = useState("");
  const open = editing || !saved.data?.scope;
  const routers = useQuery({
    queryKey: ["home-wifi-routers", home],
    queryFn: () => api.networkRouters(home),
    enabled: open,
  });
  const available = routers.data?.connections ?? [];
  const router =
    available.find((r) => r.id === routerId) ?? (available.length === 1 ? available[0] : undefined);
  const site = siteId || (router?.site_allowlist.length === 1 ? router.site_allowlist[0] : "");
  const locations = useQuery({
    queryKey: ["home-wifi-locations", home, router?.id],
    queryFn: () => api.networkRouterDiscover(home, router!.id),
    enabled: open && Boolean(router && router.site_allowlist.length > 1),
  });
  const networks = useQuery({
    queryKey: ["home-wifi-networks", home, router?.id, site],
    queryFn: () => homeWebProtection.wifiCandidates(home, router!.id, site),
    enabled: open && Boolean(router && site),
    retry: false,
  });
  const selected = networks.data?.networks.find((n) => n.network_id === networkId);
  const choose = useMutation({
    mutationFn: () => {
      if (!selected || !router || !networks.data || !saved.isSuccess)
        throw new Error("Choose your Home Wi-Fi first.");
      return homeWebProtection.chooseWifi(home, {
        connection_id: router.id,
        site_id: site,
        network_id: selected.network_id,
        expected_connection_revision: networks.data.connection_revision,
        expected_scope_revision: saved.data.scope?.revision ?? 0,
        candidate_fingerprint: selected.fingerprint,
        approved: true,
      });
    },
    retry: false,
    onSuccess: (value) => {
      cache.setQueryData(homeWifiKey(home), value);
      setEditing(false);
      setNetworkId("");
    },
    onError: () => {
      void saved.refetch();
      void networks.refetch();
    },
  });
  if (saved.isPending) return <Spinner />;
  if (saved.isError)
    return (
      <LoadFailedCard message="Couldn’t load Home Wi-Fi." onRetry={() => void saved.refetch()} />
    );
  if (!open && saved.data.scope)
    return (
      <div className="flex flex-wrap items-center gap-3 border-b border-border pb-4">
        <Wifi className="size-5 text-muted-foreground" aria-hidden="true" />
        <div className="min-w-0 flex-1">
          <p className="font-medium">Home Wi-Fi</p>
          <p className="break-words text-sm text-muted-foreground">
            {saved.data.scope.network.wifi_ssids.join(" / ")}
          </p>
        </div>
        <Button
          variant="outline"
          onClick={() => {
            choose.reset();
            setEditing(true);
          }}
        >
          Change
        </Button>
      </div>
    );
  return (
    <section aria-label="Home Wi-Fi" className="space-y-3 border-b border-border pb-5">
      <div className="flex items-center gap-2">
        <Wifi className="size-5" aria-hidden="true" />
        <h2 className="font-medium">Home Wi-Fi</h2>
        <HelpTip>
          Phones use these Wi-Fi names and address ranges to recognize Home. The connection app
          needs Wi-Fi access. Matching names and ranges are not proof of identity. This choice never
          changes your router’s DNS or firewall.
        </HelpTip>
      </div>
      <p className="text-sm text-muted-foreground">Choose the Wi-Fi your phones use.</p>
      {
        <WifiNetworkChoices
          routers={routers}
          available={available}
          id={id}
          router={router}
          setRouterId={setRouterId}
          setSiteId={setSiteId}
          setNetworkId={setNetworkId}
          choose={choose}
          site={site}
          locations={locations}
          networks={networks}
          selected={selected}
          saved={saved}
          setEditing={setEditing}
        />
      }
    </section>
  );
}

function WifiSelectionActions({
  selected,
  choose,
  networks,
  saved,
  setEditing,
}: {
  selected: import("@/api/endpoints/homeWebProtection").HomeWifiCandidate | undefined;
  choose: import("@tanstack/react-query").UseMutationResult<
    { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope },
    Error,
    void,
    unknown
  >;
  networks: import("@tanstack/react-query").UseQueryResult<
    {
      connection_revision: number;
      networks: import("@/api/endpoints/homeWebProtection").HomeWifiCandidate[];
    },
    Error
  >;
  saved:
    | import("@tanstack/query-core").QueryObserverSuccessResult<
        { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope | null },
        Error
      >
    | import("@tanstack/query-core").QueryObserverPlaceholderResult<
        { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope | null },
        Error
      >;
  setEditing: import("react").Dispatch<import("react").SetStateAction<boolean>>;
}) {
  return (
    <div className="flex gap-2">
      <Button
        disabled={!selected || choose.isPending || networks.isFetching}
        onClick={() => choose.mutate()}
      >
        {choose.isPending && <Spinner />} Use this Wi-Fi
      </Button>
      {saved.data.scope && (
        <Button variant="ghost" disabled={choose.isPending} onClick={() => setEditing(false)}>
          Cancel
        </Button>
      )}
    </div>
  );
}

function WifiNetworkChoices({
  routers,
  available,
  id,
  router,
  setRouterId,
  setSiteId,
  setNetworkId,
  choose,
  site,
  locations,
  networks,
  selected,
  saved,
  setEditing,
}: {
  routers: import("@tanstack/react-query").UseQueryResult<
    { connections: import("../../../api/endpoints/routers").RouterConnection[] },
    Error
  >;
  available: import("../../../api/endpoints/routers").RouterConnection[];
  id: string;
  router: import("../../../api/endpoints/routers").RouterConnection | undefined;
  setRouterId: import("react").Dispatch<import("react").SetStateAction<string>>;
  setSiteId: import("react").Dispatch<import("react").SetStateAction<string>>;
  setNetworkId: import("react").Dispatch<import("react").SetStateAction<string>>;
  choose: import("@tanstack/react-query").UseMutationResult<
    { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope },
    Error,
    void,
    unknown
  >;
  site: string;
  locations: import("@tanstack/react-query").UseQueryResult<
    { sites: import("../../../api/endpoints/routers").RouterSite[] },
    Error
  >;
  networks: import("@tanstack/react-query").UseQueryResult<
    {
      connection_revision: number;
      networks: import("@/api/endpoints/homeWebProtection").HomeWifiCandidate[];
    },
    Error
  >;
  selected: import("@/api/endpoints/homeWebProtection").HomeWifiCandidate | undefined;
  saved:
    | import("@tanstack/query-core").QueryObserverSuccessResult<
        { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope | null },
        Error
      >
    | import("@tanstack/query-core").QueryObserverPlaceholderResult<
        { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope | null },
        Error
      >;
  setEditing: import("react").Dispatch<import("react").SetStateAction<boolean>>;
}) {
  if (routers.isPending) return <Spinner />;
  if (routers.isError)
    return (
      <LoadFailedCard message="Couldn’t load routers." onRetry={() => void routers.refetch()} />
    );
  if (!available.length)
    return (
      <Link to="/network/router" className="text-sm text-primary underline underline-offset-4">
        Connect a router
      </Link>
    );
  return (
    <>
      {available.length > 1 && (
        <label className="block space-y-1 text-sm" htmlFor={`${id}-router`}>
          <span>Router</span>
          <select
            id={`${id}-router`}
            className={field}
            value={router?.id ?? ""}
            onChange={(e) => {
              setRouterId(e.target.value);
              setSiteId("");
              setNetworkId("");
              choose.reset();
            }}
          >
            <option value="">Choose router</option>
            {available.map((r) => (
              <option key={r.id} value={r.id}>
                {r.label}
              </option>
            ))}
          </select>
        </label>
      )}
      {router && router.site_allowlist.length > 1 && (
        <label className="block space-y-1 text-sm" htmlFor={`${id}-site`}>
          <span>Location</span>
          <select
            id={`${id}-site`}
            className={field}
            value={site}
            onChange={(e) => {
              setSiteId(e.target.value);
              setNetworkId("");
              choose.reset();
            }}
          >
            <option value="">Choose location</option>
            {router.site_allowlist.map((s, index) => (
              <option key={s} value={s}>
                {locations.data?.sites.find((location) => location.id === s)?.name ??
                  `Location ${index + 1}`}
              </option>
            ))}
          </select>
        </label>
      )}
      {router && !router.site_allowlist.length && (
        <Link to="/network/router" className="text-sm text-primary underline underline-offset-4">
          Choose a location on your router
        </Link>
      )}
      {
        <WifiSsidChoices
          networks={networks}
          id={id}
          selected={selected}
          setNetworkId={setNetworkId}
          choose={choose}
        />
      }
      {selected && (
        <div className="flex flex-wrap gap-2">
          {selected.wifi_ssids.map((name) => (
            <span key={name} className="rounded-md bg-muted px-2 py-1 text-sm whitespace-pre-wrap">
              {name}
            </span>
          ))}
        </div>
      )}
      {choose.isError && (
        <p role="alert" className="text-sm text-destructive">
          {errorText(choose.error)}
        </p>
      )}
      <WifiSelectionActions
        selected={selected}
        choose={choose}
        networks={networks}
        saved={saved}
        setEditing={setEditing}
      />
    </>
  );
}

function WifiSsidChoices({
  networks,
  id,
  selected,
  setNetworkId,
  choose,
}: {
  networks: import("@tanstack/react-query").UseQueryResult<
    {
      connection_revision: number;
      networks: import("@/api/endpoints/homeWebProtection").HomeWifiCandidate[];
    },
    Error
  >;
  id: string;
  selected: import("@/api/endpoints/homeWebProtection").HomeWifiCandidate | undefined;
  setNetworkId: import("react").Dispatch<import("react").SetStateAction<string>>;
  choose: import("@tanstack/react-query").UseMutationResult<
    { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope },
    Error,
    void,
    unknown
  >;
}) {
  if (networks.isFetching) return <Spinner />;
  if (networks.isError)
    return (
      <LoadFailedCard
        message="Couldn’t read supported Wi-Fi networks. Check the router connection."
        onRetry={() => void networks.refetch()}
      />
    );
  return (
    networks.data &&
    (networks.data.networks.length ? (
      <label className="block space-y-1 text-sm" htmlFor={`${id}-wifi`}>
        <span>Wi-Fi</span>
        <select
          id={`${id}-wifi`}
          className={field}
          value={selected?.network_id ?? ""}
          onChange={(e) => {
            setNetworkId(e.target.value);
            choose.reset();
          }}
        >
          <option value="">Choose Home Wi-Fi</option>
          {networks.data.networks.map((n) => (
            <option key={n.network_id} value={n.network_id}>
              {n.wifi_ssids.join(" / ")} — {n.label}
            </option>
          ))}
        </select>
      </label>
    ) : (
      <p className="text-sm text-muted-foreground">No supported Wi-Fi networks found here.</p>
    ))
  );
}
