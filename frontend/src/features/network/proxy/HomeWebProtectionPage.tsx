import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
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
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard } from "@/components/common/SectionCard";
import { PageLoading } from "@/features/network/components/PageLoading";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { useNetworkHousehold } from "../access/networkScope";
import { useNetworkAdmin } from "../access/useNetworkAdmin";
import { cn } from "@/lib/utils";
import { HomeWifiSelector } from "./HomeWifiSelector";

export function HomeWebProtectionPage() {
  const { id } = useNetworkHousehold();
  const admin = useNetworkAdmin(id);
  return admin ? (
    <Devices home={id} />
  ) : (
    <p className="text-sm text-muted-foreground">Ask a parent to set up web protection.</p>
  );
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
  if (devices.isPending || saved.isPending) return <PageLoading />;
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
      <SettingsPageHeader title="Web protection" />
      <HomeWifiSelector home={home} />
      {saved.data?.service.activity?.needs_attention ? (
        <ActionNotice
          tone="warning"
          title="Web activity isn’t being saved"
          action={<RetryButton label="Check again" onClick={() => void saved.refetch()} />}
        >
          The server couldn’t store the latest requests. It keeps trying.
        </ActionNotice>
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
        <ActionNotice
          title={setup.isError ? "Couldn’t set up the device" : "Couldn’t remove the device"}
        >
          {errorText(setup.error ?? remove.error)}
        </ActionNotice>
      ) : null}
      {eligible.length ? (
        <SectionCard title="Phones and tablets" rows>
          <ul className="divide-y divide-border/50">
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
        </SectionCard>
      ) : (
        <EmptyState
          title="No phones or tablets"
          icon={<Smartphone />}
          iconVariant="icon"
          action={
            <Button
              variant="outline"
              size="sm"
              nativeButton={false}
              render={<Link to="/network/household" />}
            >
              Add a device
            </Button>
          }
        />
      )}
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
    <SectionCard
      title={`Set up ${device.label}`}
      action={
        <Button size="icon-sm" variant="ghost" aria-label="Close setup" onClick={onClose}>
          <X aria-hidden="true" />
        </Button>
      }
    >
      {!valid || expired ? (
        <p role="status" className="text-sm">
          This link has ended. Close it and set up again.
        </p>
      ) : (
        <div className="flex flex-col items-start gap-5 sm:flex-row sm:items-center">
          <img
            width={208}
            height={208}
            src={`data:image/svg+xml;base64,${setup.setup_qr_svg_base64}`}
            alt={`Private setup code for ${device.label}`}
            className="size-52 rounded-lg bg-white p-2"
          />
          <div className="space-y-3">
            <p className="text-sm">
              Scan this with the phone’s camera within{" "}
              {Math.max(1, Math.round(Math.min(setup.expires_in_seconds, 600) / 60))} minutes.
            </p>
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
      )}
    </SectionCard>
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
    <li className="flex items-center gap-3 px-5 py-3 text-sm">
      <Smartphone
        className={cn("size-4 shrink-0", current ? "text-success" : "text-muted-foreground")}
        aria-hidden="true"
      />
      <span className="min-w-0 flex-1 truncate font-medium" title={device.label}>
        {device.label}
      </span>
      <span className={cn("max-sm:hidden", current ? "text-success" : "text-muted-foreground")}>
        {current ? "Ready to connect" : "Not set up"}
      </span>
      <Button
        variant="outline"
        size="sm"
        title={wifi.data?.scope ? undefined : "Choose your home Wi-Fi first"}
        disabled={pending || !wifi.data?.scope}
        onClick={() => (current ? setConfirm({ device, action: "replace" }) : setup.mutate(device))}
      >
        {setup.isPending && setup.variables?.id === device.id ? <Spinner /> : null}
        {current ? "Set up again" : "Set up"}
      </Button>
      {savedSetup ? (
        <Button
          variant="ghost"
          size="icon-sm"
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
      title={confirm?.action === "replace" ? "Set this device up again?" : "Remove web protection?"}
      confirmLabel={confirm?.action === "replace" ? "Set up again" : "Remove"}
      onClose={() => setConfirm(null)}
      onConfirm={() => {
        if (confirm) {
          if (confirm.action === "replace") setup.mutate(confirm.device);
          else remove.mutate(confirm.device);
        }
      }}
    >
      {confirm?.action === "replace"
        ? "It disconnects until you open the new setup on the phone."
        : "Also remove the Vantyr connection and certificate in the phone’s settings."}
    </ConfirmDeleteDialog>
  );
}
