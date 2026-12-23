import { useState } from "react";
import { useParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Bell } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api } from "@/api";
import { errorText } from "@/api/client";
import {
  networkAlerts,
  type AlertCursor,
  type NetworkAlertRule,
  type NetworkAlertSettings,
} from "@/api/endpoints/networkAlerts";
import { networkQueries } from "@/api/queries/network";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { registerBrowserPush } from "@/lib/browserPush";
import { getExistingSubscription, isPushSupported, subscriptionUsesKey } from "@/lib/pwa";
import { AddAlertDialog } from "./AddAlertDialog";
import { AlertMatches } from "./AlertMatches";
import { AlertRules } from "./AlertRules";

type Permission = Promise<NotificationPermission>;

export function NetworkAlertsPage() {
  const { id } = useNetworkHousehold();
  const admin = useNetworkAdmin(id);
  return <Alerts key={id} home={id} admin={admin} />;
}

/** Notification links stay bound to the actual Home, including events-only readers. */
export function ScopedAlertsRoute() {
  const { householdId = "" } = useParams();
  return (
    <div className="mx-auto w-full max-w-5xl p-4 sm:p-6">
      <Alerts key={householdId} home={householdId} admin={false} />
    </div>
  );
}

function Alerts({ home, admin }: { home: string; admin: boolean }) {
  const cache = useQueryClient();
  const [cursor, setCursor] = useState<AlertCursor | null>(null);
  const history = useQuery({
    queryKey: ["network-alerts", home, "history", cursor],
    queryFn: () => networkAlerts.history(home, cursor),
    refetchInterval: cursor ? false : 5000,
  });
  const refresh = () => {
    void history.refetch();
    if (!admin) return;
    void cache.invalidateQueries({ queryKey: ["network-alerts", home, "rules"] });
    void cache.invalidateQueries({ queryKey: ["network-alerts", home, "browser"] });
  };
  return (
    <div className="space-y-6">
      {admin ? <WatchedAlerts home={home} /> : <SettingsPageHeader title="Website alerts" />}
      <AlertMatches history={history} cursor={cursor} onCursor={setCursor} onRefresh={refresh} />
    </div>
  );
}

function useAlertNotifications(home: string) {
  const cache = useQueryClient();
  const selfKey = ["network-alerts", home, "self"];
  const capability = useQuery({
    queryKey: ["network-alerts", home, "capabilities"],
    queryFn: () => networkAlerts.capabilities(home),
  });
  const self = useQuery({ queryKey: selfKey, queryFn: () => networkAlerts.self(home) });
  const publicKey = capability.data?.public_key;
  const canNotify =
    isPushSupported() && Boolean(capability.data?.external_delivery_enabled && publicKey);
  // Read-only channel status. A Home recipient preference is not proof that
  // this browser still has a current, enrolled subscription.
  const browser = useQuery({
    queryKey: ["network-alerts", home, "browser", publicKey],
    enabled: canNotify && Boolean(self.data?.binding_id),
    queryFn: async () => {
      const sub = await getExistingSubscription();
      if (
        !publicKey ||
        !sub ||
        Notification.permission !== "granted" ||
        !subscriptionUsesKey(sub, publicKey)
      )
        return false;
      return (await api.pushSubscriptionStatus(sub.endpoint)).network_registered === true;
    },
    refetchInterval: 30_000,
  });

  /** Connects this browser once the person allows it, and returns who they are to the alerts. */
  const enroll = async (permission: Permission) => {
    const choice = await permission;
    if (choice === "denied")
      throw new Error("Notifications are blocked. Allow them in your browser’s site settings.");
    if (choice !== "granted") throw new Error("Allow notifications to be notified.");
    if (!publicKey || !capability.data?.external_delivery_enabled)
      throw new Error("Notifications aren’t available. Refresh and try again.");
    const enrolled = await registerBrowserPush(publicKey, (subscription) =>
      networkAlerts.register(home, subscription),
    );
    cache.setQueryData(selfKey, enrolled);
    return enrolled.binding_id;
  };
  return {
    canNotify,
    ownBinding: self.isSuccess ? self.data.binding_id : undefined,
    browser,
    enroll,
  };
}

type Notifications = ReturnType<typeof useAlertNotifications>;

function useAlertChanges(home: string, { ownBinding, enroll }: Notifications) {
  const cache = useQueryClient();
  const saved = () => void cache.invalidateQueries({ queryKey: ["network-alerts", home, "rules"] });
  const create = useMutation({
    mutationFn: async ({
      body,
      permission,
    }: {
      body: NetworkAlertSettings;
      permission?: Permission;
    }) =>
      networkAlerts.create(
        home,
        permission ? { ...body, recipient_binding_ids: [await enroll(permission)] } : body,
      ),
    retry: false,
    onSuccess: saved,
  });
  const notify = useMutation({
    mutationFn: async ({
      rule,
      permission,
    }: {
      rule: NetworkAlertRule;
      permission?: Permission;
    }) => {
      const recipients = permission
        ? [...new Set([...rule.settings.recipient_binding_ids, await enroll(permission)])]
        : rule.settings.recipient_binding_ids.filter((id) => id !== ownBinding);
      return networkAlerts.edit(home, rule, {
        ...rule.settings,
        recipient_binding_ids: recipients,
      });
    },
    retry: false,
    onSettled: saved,
  });
  const toggle = useMutation({
    mutationFn: ({ rule, enabled }: { rule: NetworkAlertRule; enabled: boolean }) =>
      networkAlerts.update(home, rule, enabled),
    retry: false,
    onSettled: saved,
  });
  const remove = useMutation({
    mutationFn: (rule: NetworkAlertRule) => networkAlerts.remove(home, rule),
    retry: false,
    onSuccess: saved,
  });
  return { create, notify, toggle, remove };
}

/** What is being watched, for an administrator: the list, adding one, and this browser's notifications. */
function WatchedAlerts({ home }: { home: string }) {
  const rules = useQuery({
    queryKey: ["network-alerts", home, "rules"],
    queryFn: () => networkAlerts.rules(home),
  });
  const devices = useQuery(networkQueries.devices(home));
  const notifications = useAlertNotifications(home);
  const { create, notify, toggle, remove } = useAlertChanges(home, notifications);
  const { canNotify, ownBinding, browser, enroll } = notifications;
  const deviceList = devices.data?.devices ?? [];
  const issue = notify.error ?? toggle.error ?? remove.error;
  const pending = [create, notify, toggle, remove].some((change) => change.isPending);
  const list = rules.data?.rules ?? [];

  return (
    <>
      <SettingsPageHeader
        title="Website alerts"
        actions={
          rules.data ? (
            <AddAlertDialog
              home={home}
              devices={deviceList}
              full={list.length >= rules.data.limit}
              canNotify={canNotify}
              onAdd={(body, permission) => create.mutateAsync({ body, permission })}
            />
          ) : null
        }
      />
      {canNotify && ownBinding ? <BrowserNotice browser={browser} enroll={enroll} /> : null}
      <SectionCard rows label="Watched websites">
        {issue ? (
          <p role="alert" className="px-5 py-3 text-sm text-destructive">
            {errorText(issue)}
          </p>
        ) : null}
        {rules.isPending ? (
          <div className="flex justify-center py-8">
            <Spinner />
          </div>
        ) : null}
        {rules.isError ? (
          <div role="alert" className="flex items-center gap-3 px-5 py-4 text-sm text-destructive">
            Couldn’t load the alerts.
            <RetryButton onClick={() => void rules.refetch()} />
          </div>
        ) : null}
        {rules.data && list.length === 0 ? <SectionEmpty>No alerts yet</SectionEmpty> : null}
        {list.length > 0 ? (
          <AlertRules
            rules={list}
            devices={deviceList}
            ownBinding={ownBinding}
            canNotify={canNotify}
            pending={pending}
            onToggle={(rule, enabled) => toggle.mutate({ rule, enabled })}
            onNotify={(rule, on) =>
              notify.mutate({
                rule,
                permission: on ? Notification.requestPermission() : undefined,
              })
            }
            onDelete={(rule) => remove.mutateAsync(rule).catch(() => undefined)}
          />
        ) : null}
      </SectionCard>
    </>
  );
}

/** Shown only when this person asked to be notified but this browser can't show it. */
function BrowserNotice({ browser, enroll }: Pick<Notifications, "browser" | "enroll">) {
  const connect = useMutation({
    mutationFn: (permission: Permission) => enroll(permission),
    retry: false,
    onSettled: () => void browser.refetch(),
  });
  if (browser.isError) {
    return (
      <ActionNotice
        tone="warning"
        title="Couldn’t check this browser’s notifications"
        action={<RetryButton pending={browser.isFetching} onClick={() => void browser.refetch()} />}
      />
    );
  }
  if (browser.data !== false) return null;
  return (
    <ActionNotice
      tone="warning"
      icon={<Bell />}
      title="Notifications are off in this browser"
      action={
        <Button
          variant="outline"
          size="sm"
          disabled={connect.isPending || browser.isFetching}
          onClick={() => connect.mutate(Notification.requestPermission())}
        >
          {connect.isPending ? <Spinner /> : null} Turn on
        </Button>
      }
    >
      {connect.isError ? errorText(connect.error) : null}
    </ActionNotice>
  );
}
