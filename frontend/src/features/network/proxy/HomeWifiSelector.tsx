import { useId, useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Button } from "@vantyr/ui/components/button";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { errorText, isApiError } from "@/api/client";
import {
  homeWebProtection,
  homeWifiKey,
  type HomeWifiScope,
} from "@/api/endpoints/homeWebProtection";
import type { RouterConnection } from "@/api/endpoints/routers";
import { RetryButton } from "@/components/common/ActionNotice";
import { SectionCard } from "@/components/common/SectionCard";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";

const HELP = "Phones use this to tell when they are at home. Your router isn’t changed.";

/** Which Wi-Fi counts as home: the saved choice on one row, or the form for picking it. */
export function HomeWifiSelector({ home }: { home: string }) {
  const saved = useQuery({
    queryKey: homeWifiKey(home),
    queryFn: () => homeWebProtection.wifi(home),
  });
  const [editing, setEditing] = useState(false);
  const scope = saved.data?.scope ?? null;

  if (scope && !editing) {
    return (
      <SectionCard rows label="Home Wi-Fi">
        <SettingsRow label="Home Wi-Fi" help={HELP} layout="switch">
          <span className="flex min-w-0 items-center gap-4">
            <span className="max-w-32 truncate text-sm text-muted-foreground sm:max-w-80">
              {scope.network.wifi_ssids.join(", ")}
            </span>
            <Button variant="outline" size="sm" onClick={() => setEditing(true)}>
              Change
            </Button>
          </span>
        </SettingsRow>
      </SectionCard>
    );
  }
  return (
    <SectionCard title="Home Wi-Fi" help={HELP}>
      {saved.isPending ? <Spinner /> : null}
      {saved.isError ? (
        <LoadError what="your home Wi-Fi" onRetry={() => void saved.refetch()} />
      ) : null}
      {saved.isSuccess ? (
        <WifiForm
          home={home}
          scope={scope}
          onDone={() => setEditing(false)}
          onStale={() => void saved.refetch()}
        />
      ) : null}
    </SectionCard>
  );
}

function LoadError({ what, onRetry }: { what: string; onRetry: () => void }) {
  return (
    <div className="flex flex-wrap items-center gap-3">
      <p role="alert" className="text-sm text-destructive">
        Couldn’t load {what}.
      </p>
      <RetryButton onClick={onRetry} />
    </div>
  );
}

function RouterLink({ children }: { children: ReactNode }) {
  return (
    <Button variant="outline" size="sm" nativeButton={false} render={<Link to="/network/router" />}>
      {children}
    </Button>
  );
}

/** Nothing to choose between, so it is chosen already. */
const onlyOne = <T,>(items: T[]): T | undefined => (items.length === 1 ? items[0] : undefined);

type WifiCandidates = Awaited<ReturnType<typeof homeWebProtection.wifiCandidates>>;

/** Saves the choice against exactly what was on screen; the server refuses it if either side moved on. */
function useChooseWifi({
  home,
  scope,
  router,
  site,
  network,
  revision,
  onDone,
  onFailed,
}: {
  home: string;
  scope: HomeWifiScope | null;
  router: string | undefined;
  site: string;
  network: WifiCandidates["networks"][number] | undefined;
  revision: number | undefined;
  onDone: () => void;
  onFailed: () => void;
}) {
  const cache = useQueryClient();
  return useMutation({
    mutationFn: () => {
      if (!router || !network || revision === undefined)
        throw new Error("Choose your home Wi-Fi first.");
      return homeWebProtection.chooseWifi(home, {
        connection_id: router,
        site_id: site,
        network_id: network.network_id,
        expected_connection_revision: revision,
        expected_scope_revision: scope?.revision ?? 0,
        candidate_fingerprint: network.fingerprint,
        approved: true,
      });
    },
    retry: false,
    onSuccess: (value) => {
      cache.setQueryData(homeWifiKey(home), value);
      onDone();
    },
    onError: onFailed,
  });
}

/** The router was connected with a key that can't read its Wi-Fi. Trying again would not help. */
function needsPasswordLogin(error: unknown): boolean {
  return (
    isApiError(error) &&
    error.status === 409 &&
    (error.payload as { code?: unknown } | undefined)?.code === "router_needs_password_login"
  );
}

function WifiPicker({
  networks,
  selected,
  onChange,
}: {
  networks: UseQueryResult<WifiCandidates>;
  selected: string;
  onChange: (id: string) => void;
}) {
  if (networks.isFetching) return <Spinner />;
  if (needsPasswordLogin(networks.error))
    return (
      <div className="space-y-3">
        <p className="text-sm">
          Reconnect the router with a username and password to manage Wi-Fi here.
        </p>
        <RouterLink>Go to Router</RouterLink>
      </div>
    );
  if (networks.isError)
    return <LoadError what="Wi-Fi from your router" onRetry={() => void networks.refetch()} />;
  if (!networks.data) return null;
  const known = networks.data.networks.some((n) => n.network_id === selected);
  return (
    <Choice
      label="Wi-Fi"
      value={known ? selected : ""}
      options={networks.data.networks.map((n) => ({
        value: n.network_id,
        label: `${n.wifi_ssids.join(", ")} (${n.label})`,
      }))}
      empty="No Wi-Fi found on this router."
      onChange={onChange}
    />
  );
}

interface WifiFormProps {
  home: string;
  scope: HomeWifiScope | null;
  onDone: () => void;
  /** The saved choice may have moved on since this form opened. */
  onStale: () => void;
}

function WifiForm(props: WifiFormProps) {
  const routers = useQuery({
    queryKey: ["home-wifi-routers", props.home],
    queryFn: () => api.networkRouters(props.home),
  });
  if (routers.isPending) return <Spinner />;
  if (routers.isError)
    return <LoadError what="your routers" onRetry={() => void routers.refetch()} />;
  const { connections } = routers.data;
  if (!connections.length) return <RouterLink>Connect a router</RouterLink>;
  return <WifiChoices {...props} routers={connections} />;
}

function SaveRow({
  choose,
  ready,
  impossible,
  onCancel,
}: {
  choose: ReturnType<typeof useChooseWifi>;
  ready: boolean;
  /** Nothing can be chosen until the router is connected another way. */
  impossible: boolean;
  /** Null when there is no earlier choice to go back to. */
  onCancel: (() => void) | null;
}) {
  if (impossible && !onCancel) return null;
  return (
    <>
      {choose.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(choose.error)}
        </p>
      ) : null}
      <div className="flex gap-2">
        <Button size="sm" disabled={!ready || choose.isPending} onClick={() => choose.mutate()}>
          {choose.isPending ? <Spinner /> : null} Save
        </Button>
        {onCancel ? (
          <Button variant="ghost" size="sm" disabled={choose.isPending} onClick={onCancel}>
            Cancel
          </Button>
        ) : null}
      </div>
    </>
  );
}

/** Location names come from the router; until it answers they are numbered. */
function LocationPicker({
  home,
  router,
  site,
  onChange,
}: {
  home: string;
  router: RouterConnection;
  site: string;
  onChange: (site: string) => void;
}) {
  const locations = useQuery({
    queryKey: ["home-wifi-locations", home, router.id],
    queryFn: () => api.networkRouterDiscover(home, router.id),
  });
  const names = new Map(locations.data?.sites.map((location) => [location.id, location.name]));
  return (
    <Choice
      label="Location"
      value={site}
      options={router.site_allowlist.map((id, index) => ({
        value: id,
        label: names.get(id) ?? `Location ${index + 1}`,
      }))}
      onChange={onChange}
    />
  );
}

function WifiChoices({
  home,
  routers,
  scope,
  onDone,
  onStale,
}: WifiFormProps & { routers: RouterConnection[] }) {
  const [siteId, setSiteId] = useState("");
  const [networkId, setNetworkId] = useState("");
  const [routerId, setRouterId] = useState("");
  const router = routers.find((r) => r.id === routerId) ?? onlyOne(routers);
  const sites = router?.site_allowlist ?? [];
  const site = siteId || (onlyOne(sites) ?? "");
  const networks = useQuery({
    queryKey: ["home-wifi-networks", home, router?.id, site],
    queryFn: () => homeWebProtection.wifiCandidates(home, router!.id, site),
    enabled: Boolean(router && site),
    retry: false,
  });
  const selected = networks.data?.networks.find((n) => n.network_id === networkId);
  const choose = useChooseWifi({
    home,
    scope,
    router: router?.id,
    site,
    network: selected,
    revision: networks.data?.connection_revision,
    onDone,
    onFailed: () => {
      onStale();
      void networks.refetch();
    },
  });

  if (router && sites.length === 0)
    return <RouterLink>Choose a location on your router</RouterLink>;
  return (
    <div className="max-w-md space-y-4">
      {routers.length > 1 ? (
        <Choice
          label="Router"
          value={router?.id ?? ""}
          options={routers.map((r) => ({ value: r.id, label: r.label }))}
          onChange={(value) => {
            setRouterId(value);
            setSiteId("");
            setNetworkId("");
            choose.reset();
          }}
        />
      ) : null}
      {router && sites.length > 1 ? (
        <LocationPicker
          home={home}
          router={router}
          site={site}
          onChange={(value) => {
            setSiteId(value);
            setNetworkId("");
            choose.reset();
          }}
        />
      ) : null}
      <WifiPicker
        networks={networks}
        selected={networkId}
        onChange={(value) => {
          setNetworkId(value);
          choose.reset();
        }}
      />
      <SaveRow
        choose={choose}
        ready={selected !== undefined && !networks.isFetching}
        impossible={needsPasswordLogin(networks.error)}
        onCancel={scope ? onDone : null}
      />
    </div>
  );
}

function Choice({
  label,
  value,
  options,
  empty,
  onChange,
}: {
  label: string;
  value: string;
  options: { value: string; label: string }[];
  /** Said instead of an empty list. */
  empty?: string;
  onChange: (value: string) => void;
}) {
  const id = useId();
  if (options.length === 0) return <p className="text-sm text-muted-foreground">{empty}</p>;
  return (
    <div className="space-y-2">
      <Label htmlFor={id}>{label}</Label>
      <Select value={value} onValueChange={(v) => onChange((v as string | null) ?? "")}>
        <SelectTrigger id={id} className="w-full">
          <SelectValue placeholder="Choose" />
        </SelectTrigger>
        <SelectContent>
          {options.map((option) => (
            <SelectItem key={option.value} value={option.value}>
              {option.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}
