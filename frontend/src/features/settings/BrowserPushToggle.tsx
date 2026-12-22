import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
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
          "Blocked for this site. Allow notifications in your browser’s site settings, then turn this on again.",
        );
      else if (permission === "default")
        setNotice("Not turned on. Turn this on again and choose Allow.");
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

const LABEL = "Notify me in this browser";

/** Why the switch cannot be used, or what the last press led to; null when there is nothing to say. */
function pushProblem(toggle: PushToggle, data: PushStatus): string | null {
  if (!data.serverEnabled) return "Not set up on this server.";
  if (data.permission === "denied")
    return "Blocked for this site. Allow notifications in your browser’s site settings.";
  if (data.needsReconnect && !toggle.busy) return "Disconnected, so alerts don’t arrive here.";
  return toggle.notice;
}

function PushRow({ toggle, data }: { toggle: PushToggle; data: PushStatus }) {
  const { busy } = toggle;
  const blocked = data.permission === "denied";
  const problem = pushProblem(toggle, data);
  return (
    <SettingsRow
      layout="switch"
      label={LABEL}
      description={
        problem ? (
          <span role="status" className="text-warning">
            {problem}
          </span>
        ) : undefined
      }
    >
      <div className="flex items-center gap-3">
        {busy && <Spinner />}
        {data.serverEnabled && data.needsReconnect ? (
          <Button
            variant="outline"
            size="sm"
            disabled={busy || blocked}
            onClick={() => toggle.toggle(true)}
          >
            Reconnect
          </Button>
        ) : (
          <Switch
            checked={data.subscribed}
            disabled={busy || !data.serverEnabled || (blocked && !data.subscribed)}
            onCheckedChange={toggle.toggle}
            aria-label={LABEL}
          />
        )}
      </div>
    </SettingsRow>
  );
}

function PushBody({ supported, toggle }: { supported: boolean; toggle: PushToggle }) {
  const { status } = toggle;
  if (!supported) {
    return (
      <SettingsRow
        label={LABEL}
        layout="switch"
        description="Needs HTTPS and a browser with push support."
      >
        <span className="text-sm text-muted-foreground">Not supported</span>
      </SettingsRow>
    );
  }
  return (
    <>
      {status.isError && (
        <SettingsCardBody>
          <ActionNotice
            title={
              status.data
                ? "Couldn’t re-check this browser, so this may be out of date"
                : "Couldn’t check notification status"
            }
            action={
              <RetryButton onClick={() => void status.refetch()} pending={status.isFetching} />
            }
          >
            {errorText(status.error)}
          </ActionNotice>
        </SettingsCardBody>
      )}
      {status.data ? <PushRow toggle={toggle} data={status.data} /> : null}
      {!status.data && !status.isError ? (
        <SettingsRow label={LABEL} layout="switch">
          <Spinner aria-label="Checking notification status" />
        </SettingsRow>
      ) : null}
    </>
  );
}

/**
 * Per-device controls for the PWA: install the app, and enable browser push
 * notifications for alert-rule matches on this browser. Subscription state lives
 * in the browser (Push API) and is mirrored to the server (`/api/push/*`).
 */
export function BrowserPushToggle() {
  const supported = isPushSupported();
  const { canInstall, promptInstall } = useInstallPrompt();
  const toggle = usePushToggle(supported);
  const actionError = toggle.enable.error ?? toggle.disable.error;

  return (
    <SettingsSection
      title="This browser"
      action={
        canInstall ? (
          <Button variant="outline" size="sm" onClick={() => void promptInstall()}>
            <Download /> Install app
          </Button>
        ) : undefined
      }
    >
      <PushBody supported={supported} toggle={toggle} />
      {actionError && (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertTitle>
              {toggle.enable.error
                ? "Couldn’t turn on notifications"
                : "Couldn’t turn off notifications"}
            </AlertTitle>
            <AlertDescription>{errorText(actionError)}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      )}
    </SettingsSection>
  );
}
