import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Download } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { getExistingSubscription, isPushSupported, subscriptionUsesKey } from "@/lib/pwa";
import { registerBrowserPush } from "@/lib/browserPush";
import { useInstallPrompt } from "@/hooks/useInstallPrompt";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsCardBody, SettingsRow, SettingsSection } from "./components/SettingsLayout";

type NotifPermission = "default" | "granted" | "denied";

interface PushStatus {
  serverEnabled: boolean;
  publicKey: string | null;
  subscribed: boolean;
  needsReconnect: boolean;
  permission: NotifPermission;
}

/** Browser permission/key plus the current account's explicit enrollment. */
const pushStatusKey = ["push", "browser-status"] as const;

async function fetchPushStatus(): Promise<PushStatus> {
  const [key, existing] = await Promise.all([api.pushVapidPublicKey(), getExistingSubscription()]);
  const enrollment = existing ? await api.pushSubscriptionStatus(existing.endpoint) : null;
  return {
    serverEnabled: key.enabled,
    publicKey: key.publicKey,
    subscribed: Boolean(
      Notification.permission === "granted" &&
      enrollment?.agent_registered &&
      existing &&
      key.publicKey &&
      subscriptionUsesKey(existing, key.publicKey),
    ),
    needsReconnect: Boolean(
      existing &&
      key.publicKey &&
      (!enrollment?.registered || !subscriptionUsesKey(existing, key.publicKey)),
    ),
    permission: Notification.permission as NotifPermission,
  };
}

async function registerPushSubscription(publicKey: string): Promise<void> {
  await registerBrowserPush(publicKey, api.pushSubscribe);
}

/** Tells the server first, so a refused request leaves this browser still subscribed and the switch still honest. */
async function removePushSubscription(): Promise<void> {
  const sub = await getExistingSubscription();
  if (!sub) return;
  await api.pushUnsubscribe(sub.endpoint);
  if (!(await sub.unsubscribe())) {
    throw new Error(
      "The server stopped notifications, but this browser could not remove its subscription. Try again.",
    );
  }
}

function usePushToggle(supported: boolean) {
  const queryClient = useQueryClient();
  const status = useQuery({
    queryKey: pushStatusKey,
    queryFn: fetchPushStatus,
    enabled: supported,
  });
  const [notice, setNotice] = useState<string | null>(null);

  // Whatever happened, the browser is the source of truth: read it again rather than assume.
  // Returning the promise keeps the action pending until the new state is in, so the switch never flickers.
  const reread = () => queryClient.invalidateQueries({ queryKey: pushStatusKey });

  const enable = useMutation({
    mutationFn: async () => {
      const permission = (await Notification.requestPermission()) as NotifPermission;
      if (permission !== "granted") return permission;
      const key = status.data?.publicKey;
      if (!key) throw new Error("The server has no push key to subscribe with.");
      await registerPushSubscription(key);
      return permission;
    },
    onSuccess: (permission) => {
      if (permission === "denied")
        setNotice(
          "Notifications are blocked for this site. Allow them in your browser's site settings, then turn this on again.",
        );
      else if (permission === "default")
        setNotice(
          "Permission wasn't given, so nothing was turned on. Turn this on again and choose Allow.",
        );
    },
    onSettled: reread,
  });
  const disable = useMutation({ mutationFn: removePushSubscription, onSettled: reread });

  return {
    status,
    notice,
    enable,
    disable,
    busy: enable.isPending || disable.isPending,
    toggle: (checked: boolean) => {
      if (enable.isPending || disable.isPending) return;
      setNotice(null);
      enable.reset();
      disable.reset();
      if (checked) enable.mutate();
      else disable.mutate();
    },
  };
}

type PushToggle = ReturnType<typeof usePushToggle>;

function StatusLoadFailed({ toggle }: { toggle: PushToggle }) {
  const { status } = toggle;
  return (
    <Alert variant="destructive">
      <AlertTitle>Couldn&apos;t check notification status</AlertTitle>
      <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
        <span>{errorText(status.error)}</span>
        <Button
          variant="outline"
          size="sm"
          disabled={status.isFetching}
          onClick={() => void status.refetch()}
        >
          Try again
        </Button>
      </AlertDescription>
    </Alert>
  );
}

function PushSwitch({ toggle, data }: { toggle: PushToggle; data: PushStatus }) {
  const { status, enable, disable, busy, notice } = toggle;
  const state = enable.isPending
    ? "Turning on…"
    : disable.isPending
      ? "Turning off…"
      : data.needsReconnect
        ? "Needs reconnection"
        : data.subscribed
          ? "On"
          : "Off";
  return (
    <>
      {status.isError && (
        <Alert variant="destructive">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>Couldn&apos;t re-check this browser, so the state below may be out of date.</span>
            <Button
              variant="outline"
              size="sm"
              disabled={status.isFetching}
              onClick={() => void status.refetch()}
            >
              Try again
            </Button>
          </AlertDescription>
        </Alert>
      )}
      <BrowserNotificationSetting data={data} state={state} busy={busy} toggle={toggle} />
      {data.permission === "denied" && (
        <p className="text-sm text-muted-foreground">
          Notifications are blocked for this site. Allow them in your browser&apos;s site settings
          to turn this on.
        </p>
      )}
      {notice && data.permission !== "denied" && (
        <p role="status" className="text-sm text-muted-foreground">
          {notice}
        </p>
      )}
    </>
  );
}

function PushBody({ supported, toggle }: { supported: boolean; toggle: PushToggle }) {
  const data = toggle.status.data;
  if (!supported) {
    return (
      <Alert>
        <AlertTitle>Not supported on this browser</AlertTitle>
        <AlertDescription>
          This browser can&apos;t receive push notifications here (it needs HTTPS).
        </AlertDescription>
      </Alert>
    );
  }
  if (!data) {
    return toggle.status.isError ? (
      <StatusLoadFailed toggle={toggle} />
    ) : (
      <div className="flex items-center gap-2 text-sm text-muted-foreground">
        <Spinner /> Checking notification status…
      </div>
    );
  }
  if (!data.serverEnabled) {
    return (
      <Alert>
        <AlertTitle>Browser push isn&apos;t set up on the server</AlertTitle>
        <AlertDescription>Browser notifications aren’t available on this server.</AlertDescription>
      </Alert>
    );
  }
  return <PushSwitch toggle={toggle} data={data} />;
}

/**
 * Per-device controls for the PWA: install the app, and enable browser push
 * notifications for alert-rule matches on this browser. Subscription state lives
 * in the browser (Push API) and is mirrored to the server (`/api/push/*`).
 */
export function BrowserPushToggle() {
  const supported = isPushSupported();
  const { canInstall, installed, promptInstall } = useInstallPrompt();
  const toggle = usePushToggle(supported);
  const actionError = toggle.enable.error ?? toggle.disable.error;

  return (
    <SettingsSection
      title="Browser notifications"
      help="Get OS notifications for alert-rule matches on this device, even when the dashboard tab is closed. This is per-browser: turn it on in each browser you want notified."
      action={
        canInstall ? (
          <Button variant="outline" size="sm" onClick={() => void promptInstall()}>
            <Download /> Install app
          </Button>
        ) : installed ? (
          <span className="text-sm font-medium text-success">App installed</span>
        ) : undefined
      }
    >
      <SettingsCardBody className="space-y-4">
        <PushBody supported={supported} toggle={toggle} />
        {actionError && (
          <Alert variant="destructive">
            <AlertTitle>
              {toggle.enable.error
                ? "Couldn't turn on notifications"
                : "Couldn't turn off notifications"}
            </AlertTitle>
            <AlertDescription>{errorText(actionError)}</AlertDescription>
          </Alert>
        )}
      </SettingsCardBody>
    </SettingsSection>
  );
}

function BrowserNotificationSetting({
  data,
  state,
  busy,
  toggle,
}: {
  data: PushStatus;
  state: "Turning on…" | "Turning off…" | "Needs reconnection" | "On" | "Off";
  busy: boolean;
  toggle: {
    status: import("@tanstack/react-query").UseQueryResult<PushStatus, Error>;
    notice: string | null;
    enable: import("@tanstack/react-query").UseMutationResult<
      "denied" | "default" | "granted",
      Error,
      void,
      unknown
    >;
    disable: import("@tanstack/react-query").UseMutationResult<void, Error, void, unknown>;
    busy: boolean;
    toggle: (checked: boolean) => void;
  };
}) {
  return (
    <SettingsRow
      layout="switch"
      label="Alert notifications on this browser"
      description={
        <span className={data.subscribed ? "font-medium text-success" : "font-medium"}>
          {state}
        </span>
      }
      className="px-0 py-0"
    >
      <div className="flex items-center gap-3">
        {busy && <Spinner />}
        {data.needsReconnect ? (
          <Button
            variant="outline"
            size="sm"
            disabled={busy || data.permission === "denied"}
            onClick={() => toggle.toggle(true)}
          >
            Reconnect
          </Button>
        ) : (
          <Switch
            checked={data.subscribed}
            disabled={busy || (data.permission === "denied" && !data.subscribed)}
            onCheckedChange={toggle.toggle}
            aria-label="Alert notifications on this browser"
          />
        )}
      </div>
    </SettingsRow>
  );
}
