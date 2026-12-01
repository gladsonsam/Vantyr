import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Copy, ExternalLink, Smartphone, Trash2, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import {
  homeWebProtection,
  homeWifiKey,
  type HomeWebSetup,
} from "@/api/endpoints/homeWebProtection";
import { networkQueries } from "@/api/queries/network";
import type { NetworkDevice } from "@/api/types/network";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { useNetworkHousehold } from "../access/networkScope";
import { useNetworkAdmin } from "../access/useNetworkAdmin";
import { HomeWifiSelector } from "./HomeWifiSelector";

export function HomeWebProtectionPage() {
  const { id } = useNetworkHousehold();
  const admin = useNetworkAdmin(id);
  return admin ? <Devices home={id} /> : <p>Ask a parent to set up web protection.</p>;
}

function Devices({ home }: { home: string }) {
  const cache = useQueryClient();
  const queryKey = ["home-web-protection", home];
  const devices = useQuery(networkQueries.devices(home));
  const wifi = useQuery({
    queryKey: homeWifiKey(home),
    queryFn: () => homeWebProtection.wifi(home),
  });
  const saved = useQuery({
    queryKey,
    queryFn: () => homeWebProtection.devices(home),
    refetchInterval: 5000,
  });
  const [link, setLink] = useState<{ device: NetworkDevice; setup: HomeWebSetup } | null>(null);
  const [confirm, setConfirm] = useState<{
    device: NetworkDevice;
    action: "replace" | "remove";
  } | null>(null);
  const setup = useMutation({
    mutationFn: (device: NetworkDevice) => homeWebProtection.setup(home, device.id),
    gcTime: 0,
    retry: false,
    onError: () => setConfirm(null),
    onSuccess: (result, device) => {
      setConfirm(null);
      setLink({ device, setup: result });
      void cache.invalidateQueries({ queryKey });
    },
  });
  const remove = useMutation({
    mutationFn: (device: NetworkDevice) => homeWebProtection.remove(home, device.id),
    retry: false,
    onError: () => setConfirm(null),
    onSuccess: () => {
      setConfirm(null);
      void cache.invalidateQueries({ queryKey });
    },
  });
  function closeLink() {
    setLink(null);
    setup.reset();
  }
  const eligible =
    devices.data?.devices.filter((device) => ["phone", "tablet"].includes(device.device_type)) ??
    [];
  const pending = setup.isPending || remove.isPending;
  if (devices.isPending || saved.isPending)
    return (
      <div role="status">
        <Spinner /> Loading devices…
      </div>
    );
  if (devices.isError || saved.isError)
    return (
      <LoadFailedCard
        message="Couldn’t load web protection."
        onRetry={() => {
          void devices.refetch();
          void saved.refetch();
        }}
      />
    );
  return (
    <div className="space-y-6">
      <SettingsPageHeader
        title="Web protection"
        description="Add extra website filtering to a phone or tablet."
      />
      <HomeWifiSelector home={home} />
      <Link
        to="/network/activity?view=web"
        className="inline-flex items-center gap-2 text-sm font-medium text-primary underline-offset-4 hover:underline"
      >
        Web requests
        <ExternalLink className="size-4" aria-hidden="true" />
      </Link>
      {saved.data?.service.activity?.needs_attention ? (
        <p role="status" className="text-sm text-destructive">
          Web activity isn’t being saved. The connection needs attention.
        </p>
      ) : null}
      {link ? (
        <PrivateSetup
          key={link.setup.setup_url}
          device={link.device}
          setup={link.setup}
          onClose={closeLink}
        />
      ) : null}
      {setup.isError || remove.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(setup.error ?? remove.error)}
        </p>
      ) : null}
      {eligible.length ? (
        <ul className="divide-y divide-border rounded-xl border border-border">
          {eligible.map((device) => {
            const savedSetup = saved.data?.devices.find((row) => row.device_id === device.id);
            const current =
              savedSetup &&
              !savedSetup.revoked_at &&
              savedSetup.authorization_current !== false &&
              Date.parse(savedSetup.expires_at) > saved.dataUpdatedAt;
            return (
              <WebProtectionDevice
                device={device}
                current={current}
                pending={pending}
                wifi={wifi}
                setConfirm={setConfirm}
                setup={setup}
                savedSetup={savedSetup}
                key={device.id}
              />
            );
          })}
        </ul>
      ) : (
        <div className="space-y-3 rounded-xl border border-border p-6">
          <Smartphone className="size-6 text-muted-foreground" aria-hidden="true" />
          <p>Add a phone or tablet to get started.</p>
          <Link
            to="/network/household"
            className="text-sm font-medium text-primary underline-offset-4 hover:underline"
          >
            People & devices
          </Link>
        </div>
      )}
      <details className="text-sm">
        <summary className="cursor-pointer text-muted-foreground">How it works</summary>
        <p className="mt-3 max-w-prose text-muted-foreground">
          The phone connects through your home using a supported connection app. You approve a home
          certificate on the phone. Some apps do not accept this certificate; DNS blocking remains
          separate. Removing access here does not remove the phone’s connection or certificate.
        </p>
      </details>
      <WebProtectionConfirmation
        confirm={confirm}
        pending={pending}
        setConfirm={setConfirm}
        setup={setup}
        remove={remove}
      />
    </div>
  );
}

function PrivateSetup({
  device,
  setup,
  onClose,
}: {
  device: NetworkDevice;
  setup: HomeWebSetup;
  onClose: () => void;
}) {
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const [expired, setExpired] = useState(false);
  useEffect(() => {
    const timer = setTimeout(
      () => setExpired(true),
      Math.min(setup.expires_in_seconds, 600) * 1000,
    );
    return () => clearTimeout(timer);
  }, [setup.expires_in_seconds]);
  const url = URL.canParse(setup.setup_url) ? new URL(setup.setup_url) : null;
  const valid =
    url?.protocol === "https:" &&
    url.pathname === "/network/device-setup" &&
    !url.username &&
    !url.password &&
    !url.search &&
    /^#[A-Za-z0-9_-]{43}$/.test(url.hash) &&
    /^[A-Za-z0-9+/=]+$/.test(setup.setup_qr_svg_base64);
  return (
    <section
      aria-label={`Set up ${device.label}`}
      className="space-y-4 rounded-xl border border-border p-5"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 className="font-medium">Set up {device.label}</h2>
        <Button size="icon" variant="ghost" aria-label="Close private setup" onClick={onClose}>
          <X aria-hidden="true" />
        </Button>
      </div>
      {!valid || expired ? (
        <p role="status" className="text-sm">
          This setup link is unavailable. Close it and set up again.
        </p>
      ) : (
        <>
          <div className="flex flex-col items-start gap-5 sm:flex-row sm:items-center">
            <img
              width={208}
              height={208}
              src={`data:image/svg+xml;base64,${setup.setup_qr_svg_base64}`}
              alt={`Private setup code for ${device.label}`}
              className="size-52 rounded-lg bg-white p-2"
            />
            <div className="space-y-3">
              <p className="text-sm">Scan with this phone’s camera.</p>
              <p className="text-sm text-muted-foreground">Private link / expires in 10 minutes</p>
              <div className="flex flex-wrap gap-2">
                <Button
                  variant="outline"
                  onClick={() => {
                    void Promise.resolve()
                      .then(() => navigator.clipboard.writeText(setup.setup_url))
                      .then(
                        () => {
                          setCopied(true);
                          setCopyError(false);
                        },
                        () => setCopyError(true),
                      );
                  }}
                >
                  <Copy aria-hidden="true" />
                  {copied ? "Copied" : "Copy link"}
                </Button>
                <Button
                  variant="outline"
                  onClick={() => window.open(setup.setup_url, "_blank", "noopener,noreferrer")}
                >
                  <ExternalLink aria-hidden="true" />
                  Open here
                </Button>
              </div>
              {copyError ? (
                <p role="alert" className="text-sm text-destructive">
                  Couldn’t copy. Scan the code instead.
                </p>
              ) : null}
              <p role="status" className="sr-only">
                {copied ? "Setup link copied" : ""}
              </p>
            </div>
          </div>
        </>
      )}
    </section>
  );
}

function WebProtectionDevice({
  device,
  current,
  pending,
  wifi,
  setConfirm,
  setup,
  savedSetup,
}: {
  device: NetworkDevice;
  current: boolean | undefined;
  pending: boolean;
  wifi: import("@tanstack/react-query").UseQueryResult<
    { scope: import("@/api/endpoints/homeWebProtection").HomeWifiScope | null },
    Error
  >;
  setConfirm: import("react").Dispatch<
    import("react").SetStateAction<{ device: NetworkDevice; action: "replace" | "remove" } | null>
  >;
  setup: import("@tanstack/react-query").UseMutationResult<
    HomeWebSetup,
    Error,
    NetworkDevice,
    unknown
  >;
  savedSetup: import("@/api/endpoints/homeWebProtection").HomeWebDevice | undefined;
}) {
  return (
    <li key={device.id} className="flex flex-wrap items-center gap-3 p-4">
      <Smartphone className="size-5 shrink-0 text-muted-foreground" aria-hidden="true" />
      <div className="min-w-0 flex-1">
        <p className="break-words font-medium">{device.label}</p>
        <p className="text-sm text-muted-foreground">
          {current ? "Setup saved / connection not yet verified here" : "Not set up"}
        </p>
      </div>
      <Button
        variant={current ? "outline" : "default"}
        disabled={pending || !wifi.data?.scope}
        onClick={() => (current ? setConfirm({ device, action: "replace" }) : setup.mutate(device))}
      >
        {setup.isPending && setup.variables?.id === device.id ? <Spinner /> : null}
        {current ? "Set up again" : "Set up"}
      </Button>
      {savedSetup ? (
        <Button
          variant="ghost"
          size="icon"
          aria-label={`Remove web protection for ${device.label}`}
          disabled={pending}
          onClick={() => setConfirm({ device, action: "remove" })}
        >
          <Trash2 aria-hidden="true" />
        </Button>
      ) : null}
    </li>
  );
}

function WebProtectionConfirmation({
  confirm,
  pending,
  setConfirm,
  setup,
  remove,
}: {
  confirm: { device: NetworkDevice; action: "replace" | "remove" } | null;
  pending: boolean;
  setConfirm: import("react").Dispatch<
    import("react").SetStateAction<{ device: NetworkDevice; action: "replace" | "remove" } | null>
  >;
  setup: import("@tanstack/react-query").UseMutationResult<
    HomeWebSetup,
    Error,
    NetworkDevice,
    unknown
  >;
  remove: import("@tanstack/react-query").UseMutationResult<
    { ok: boolean },
    Error,
    NetworkDevice,
    unknown
  >;
}) {
  return (
    <ConfirmDeleteDialog
      open={confirm !== null}
      pending={pending}
      title={
        confirm?.action === "replace" ? "Replace this phone’s setup?" : "Remove web protection?"
      }
      confirmLabel={confirm?.action === "replace" ? "Replace setup" : "Remove access"}
      onClose={() => setConfirm(null)}
      onConfirm={() => {
        if (confirm) {
          if (confirm.action === "replace") setup.mutate(confirm.device);
          else remove.mutate(confirm.device);
        }
      }}
    >
      {confirm?.action === "replace"
        ? "The previous connection will stop. Open the new setup on the phone to reconnect."
        : "This stops the phone’s access. Also remove its Vantyr connection and certificate in the phone’s settings."}
    </ConfirmDeleteDialog>
  );
}
