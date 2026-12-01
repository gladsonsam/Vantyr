import { useId, useState, type FormEvent } from "react";
import { Link, useParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Bell, BellRing, Plus, RefreshCw, Trash2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { errorText } from "@/api/client";
import { api } from "@/api";
import {
  networkAlerts,
  type NetworkAlertRule,
  type NetworkAlertSettings,
  type AlertCursor,
  type NetworkAlertMatch,
} from "@/api/endpoints/networkAlerts";
import { networkQueries } from "@/api/queries/network";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { HelpTip } from "@/components/common/HelpTip";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { Switch } from "@/components/common/SettingsSwitch";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { registerBrowserPush } from "@/lib/browserPush";
import { getExistingSubscription, isPushSupported, subscriptionUsesKey } from "@/lib/pwa";

function conditionText(rule: NetworkAlertRule) {
  const condition = rule.settings.condition;
  switch (condition.kind) {
    case "domain":
      return condition.host;
    case "keyword":
      return condition.pattern;
    case "path":
      return condition.host + condition.path;
    case "url":
      return condition.origin + condition.path;
    case "blocked_category":
      return condition.category_key;
  }
}

function deliveryLabel(delivery: NetworkAlertMatch["delivery"]) {
  if (!delivery) return "In-app";
  if (delivery.browsers_pending || delivery.pending || delivery.retryable) return "Queued";
  if (delivery.browsers_accepted)
    return delivery.browsers_failed || delivery.browsers_cancelled
      ? "Partly accepted"
      : "Accepted by service";
  if (delivery.browsers_failed || delivery.terminal) return "Failed";
  if (delivery.browsers_cancelled) return "Stopped";
  return "In-app";
}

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
  const rulesKey = ["network-alerts", home, "rules"];
  const [cursor, setCursor] = useState<AlertCursor | null>(null);
  const history = useQuery({
    queryKey: ["network-alerts", home, "history", cursor],
    queryFn: () => networkAlerts.history(home, cursor),
    refetchInterval: cursor ? false : 5000,
  });
  const rules = useQuery({
    queryKey: rulesKey,
    queryFn: () => networkAlerts.rules(home),
    enabled: admin,
  });
  const devices = useQuery({ ...networkQueries.devices(home), enabled: admin });
  const capability = useQuery({
    queryKey: ["network-alerts", home, "capabilities"],
    queryFn: () => networkAlerts.capabilities(home),
    enabled: admin,
  });
  const self = useQuery({
    queryKey: ["network-alerts", home, "self"],
    queryFn: () => networkAlerts.self(home),
    enabled: admin,
  });
  const [notifyMe, setNotifyMe] = useState(false);
  const canNotify = notificationDeliveryAvailable(capability.data);
  // Read-only channel status. A Home recipient preference is not proof that
  // this browser still has a current, enrolled subscription.
  const browser = useQuery({
    queryKey: ["network-alerts", home, "browser", capability.data?.public_key],
    enabled: admin && canNotify && Boolean(self.data?.binding_id),
    queryFn: async () => {
      const key = capability.data?.public_key;
      const sub = await getExistingSubscription();
      if (!key || !sub || Notification.permission !== "granted" || !subscriptionUsesKey(sub, key))
        return false;
      return (await api.pushSubscriptionStatus(sub.endpoint)).network_registered === true;
    },
    refetchInterval: 30_000,
  });
  const [adding, setAdding] = useState(false);
  const [domain, setDomain] = useState("");
  const [watch, setWatch] = useState("website");
  const [category, setCategory] = useState("");
  const [device, setDevice] = useState("all");
  const [formError, setFormError] = useState("");
  const [deleting, setDeleting] = useState<NetworkAlertRule | null>(null);
  const domainId = useId();
  const watchId = useId();
  const categoryId = useId();
  const deviceId = useId();
  const categories = useQuery({
    queryKey: ["network-alerts", home, "categories"],
    queryFn: () => networkAlerts.categories(home),
    enabled: admin && adding,
  });
  const selectedCategory = categories.data?.categories.find(
    (row) => row.key === category && row.enabled,
  );
  const canWatchCategory = categories.data?.classifier_enabled && selectedCategory;
  const hasCategories = categories.data?.categories.some((row) => row.enabled);
  const saved = () => {
    void cache.invalidateQueries({ queryKey: rulesKey });
  };
  async function enroll(permission: Promise<NotificationPermission>) {
    const choice = await permission;
    if (choice === "denied")
      throw new Error(
        "Notifications are blocked for this site. Allow them in your browser’s site settings, then try again.",
      );
    if (choice !== "granted") throw new Error("Allow browser notifications to use Notify me.");
    const key = capability.data?.public_key;
    if (!key || !capability.data?.external_delivery_enabled)
      throw new Error("Browser notifications are unavailable. Refresh and try again.");
    const enrolled = await registerBrowserPush(key, (subscription) =>
      networkAlerts.register(home, subscription),
    );
    cache.setQueryData(["network-alerts", home, "self"], enrolled);
    return enrolled.binding_id;
  }
  const create = useMutation({
    mutationFn: async ({
      body,
      permission,
    }: {
      body: NetworkAlertSettings;
      permission?: Promise<NotificationPermission>;
    }) =>
      networkAlerts.create(
        home,
        permission ? { ...body, recipient_binding_ids: [await enroll(permission)] } : body,
      ),
    retry: false,
    onSuccess: () => {
      saved();
      setDomain("");
      setCategory("");
      setNotifyMe(false);
      setAdding(false);
    },
  });
  const reconnect = useMutation({
    mutationFn: (permission: Promise<NotificationPermission>) => enroll(permission),
    retry: false,
    onSettled: () => void browser.refetch(),
  });
  const notification = useMutation({
    mutationFn: async ({
      rule,
      permission,
    }: {
      rule: NetworkAlertRule;
      permission?: Promise<NotificationPermission>;
    }) => {
      const own = self.data?.binding_id;
      const recipients = permission
        ? [...new Set([...rule.settings.recipient_binding_ids, await enroll(permission)])]
        : rule.settings.recipient_binding_ids.filter((id) => id !== own);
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
    onSuccess: () => {
      setDeleting(null);
      saved();
    },
  });
  const pending = [create, toggle, remove, notification, reconnect].some(
    (action) => action.isPending,
  );
  function submit(event: FormEvent) {
    event.preventDefault();
    setFormError("");
    let host = "";
    if (watch === "category") {
      if (!canWatchCategory) {
        setFormError("Choose an available category.");
        return;
      }
    } else
      try {
        const url = new URL(`https://${domain.trim()}`);
        if (
          url.username ||
          url.password ||
          url.pathname !== "/" ||
          url.search ||
          url.hash ||
          url.port ||
          !url.hostname
        )
          throw new Error();
        host = url.hostname.toLowerCase();
      } catch {
        setFormError("Enter a website name, such as example.com.");
        return;
      }
    if (notifyMe && !canNotify) {
      setFormError("Browser notifications are unavailable. Refresh and try again.");
      return;
    }
    const permission = notifyMe ? Notification.requestPermission() : undefined;
    create.mutate({
      body: {
        family: "network",
        name: watch === "category" ? `${selectedCategory!.label} blocked` : host,
        enabled: true,
        scope: device === "all" ? { kind: "household" } : { kind: "device", device_id: device },
        condition:
          watch === "category"
            ? { kind: "blocked_category", category_key: category }
            : { kind: "domain", host, mode: "suffix" },
        cooldown_secs: 300,
        recipient_binding_ids: [],
      },
      permission,
    });
  }
  const issue = [create.error, toggle.error, notification.error, reconnect.error].find(
    (error) => error != null,
  );
  return (
    <div className="space-y-7">
      <AlertPageToolbar
        admin={admin}
        canNotify={canNotify}
        self={self}
        browser={browser}
        pending={pending}
        reconnect={reconnect}
        history={history}
        rules={rules}
        create={create}
        setFormError={setFormError}
        setAdding={setAdding}
        adding={adding}
      />
      {admin && adding && (
        <form
          onSubmit={submit}
          className="flex flex-wrap items-end gap-3 rounded-xl border border-border p-4"
        >
          <div className="w-full space-y-2 sm:w-44">
            <label htmlFor={watchId} className="text-sm font-medium">
              Watch
            </label>
            <Select
              value={watch}
              onValueChange={(value) => {
                setWatch(value ?? "website");
                setFormError("");
              }}
            >
              <SelectTrigger id={watchId}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="website">Website</SelectItem>
                <SelectItem value="category">Blocked category</SelectItem>
              </SelectContent>
            </Select>
          </div>
          {
            <AlertWatchFields
              watch={watch}
              domainId={domainId}
              domain={domain}
              setDomain={setDomain}
              categoryId={categoryId}
              category={category}
              setCategory={setCategory}
              categories={categories}
              hasCategories={hasCategories}
            />
          }
          <div className="w-full space-y-2 sm:w-52">
            <label htmlFor={deviceId} className="text-sm font-medium">
              Devices
            </label>
            <Select value={device} onValueChange={(value) => setDevice(value ?? "all")}>
              <SelectTrigger id={deviceId}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">All devices</SelectItem>
                {devices.data?.devices.map((row) => (
                  <SelectItem key={row.id} value={row.id}>
                    {row.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <CreateAlertButton
            pending={pending}
            rules={rules}
            watch={watch}
            canWatchCategory={canWatchCategory}
            create={create}
          />
          <AlertNotificationOption
            canNotify={canNotify}
            notifyMe={notifyMe}
            pending={pending}
            setNotifyMe={setNotifyMe}
          />
          <Button variant="ghost" type="button" disabled={pending} onClick={() => setAdding(false)}>
            Cancel
          </Button>
          {(formError || create.isError) && (
            <p role="alert" className="w-full text-sm text-destructive">
              {formError || errorText(create.error)}
            </p>
          )}
        </form>
      )}
      {issue && !adding && (
        <p role="alert" className="text-sm text-destructive">
          {errorText(issue)}
        </p>
      )}
      {admin && (
        <SavedAlertRules
          rules={rules}
          devices={devices}
          pending={pending}
          toggle={toggle}
          self={self}
          canNotify={canNotify}
          notification={notification}
          remove={remove}
          setDeleting={setDeleting}
        />
      )}
      <AlertHistorySection history={history} cursor={cursor} setCursor={setCursor} />
      <ConfirmDeleteDialog
        open={deleting !== null}
        pending={remove.isPending}
        title="Delete this alert?"
        onClose={() => {
          if (!remove.isPending) setDeleting(null);
        }}
        onConfirm={() => {
          if (deleting) remove.mutate(deleting);
        }}
      >
        Future matches will stop. Retained history stays until its normal expiry.
        {remove.isError && (
          <span role="alert" className="mt-2 block text-destructive">
            {errorText(remove.error)}
          </span>
        )}
      </ConfirmDeleteDialog>
    </div>
  );
}

function AlertPageToolbar({
  admin,
  canNotify,
  self,
  browser,
  pending,
  reconnect,
  history,
  rules,
  create,
  setFormError,
  setAdding,
  adding,
}: {
  admin: boolean;
  canNotify: boolean;
  self: import("@tanstack/react-query").UseQueryResult<{ binding_id: string | null }, Error>;
  browser: import("@tanstack/react-query").UseQueryResult<boolean, Error>;
  pending: boolean;
  reconnect: import("@tanstack/react-query").UseMutationResult<
    string,
    Error,
    Promise<NotificationPermission>,
    unknown
  >;
  history: import("@tanstack/react-query").UseQueryResult<
    {
      rows: import("@/api/endpoints/networkAlerts").AlertHistoryRow[];
      next: AlertCursor | null;
      storage?: {
        skipped_observations: number;
        skipped_saturated: boolean;
        last_skipped_at: string | null;
      };
    },
    Error
  >;
  rules: import("@tanstack/react-query").UseQueryResult<
    { rules: NetworkAlertRule[]; limit: number },
    Error
  >;
  create: import("@tanstack/react-query").UseMutationResult<
    NetworkAlertRule,
    Error,
    { body: NetworkAlertSettings; permission?: Promise<NotificationPermission> },
    unknown
  >;
  setFormError: import("react").Dispatch<import("react").SetStateAction<string>>;
  setAdding: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  adding: boolean;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <SettingsPageHeader title="Alerts" />
      <div className="flex items-center gap-2">
        <HelpTip>
          Matches appear here while DNS or web requests are reported. Notify me needs browser
          permission and a signed-in session. A push-service acceptance is not proof of display.
          Category alerts require a blocked request with a known category; a list label alone is not
          classification. Missing matches do not prove a website was not visited.
        </HelpTip>
        {admin &&
          canNotify &&
          self.data?.binding_id &&
          !browser.isError &&
          browser.data === false && (
            <Button
              variant="outline"
              disabled={pending || browser.isFetching}
              onClick={() => {
                reconnect.reset();
                reconnect.mutate(Notification.requestPermission());
              }}
            >
              <Bell className="size-4" aria-hidden="true" /> Connect this browser
            </Button>
          )}
        {admin && canNotify && browser.isError && (
          <Button
            variant="outline"
            disabled={browser.isFetching}
            onClick={() => void browser.refetch()}
          >
            <RefreshCw className="size-4" aria-hidden="true" /> Check notifications
          </Button>
        )}
        <Button
          variant="ghost"
          size="icon"
          aria-label="Refresh alerts"
          disabled={history.isFetching}
          onClick={() => {
            void history.refetch();
            if (admin) {
              void rules.refetch();
              if (self.data?.binding_id && canNotify) void browser.refetch();
            }
          }}
        >
          <RefreshCw className="size-4" aria-hidden="true" />
        </Button>
        {admin && (
          <Button
            onClick={() => {
              create.reset();
              setFormError("");
              setAdding(!adding);
            }}
          >
            <Plus className="size-4" aria-hidden="true" /> Add alert
          </Button>
        )}
      </div>
    </div>
  );
}

function AlertWatchFields({
  watch,
  domainId,
  domain,
  setDomain,
  categoryId,
  category,
  setCategory,
  categories,
  hasCategories,
}: {
  watch: string;
  domainId: string;
  domain: string;
  setDomain: import("react").Dispatch<import("react").SetStateAction<string>>;
  categoryId: string;
  category: string;
  setCategory: import("react").Dispatch<import("react").SetStateAction<string>>;
  categories: import("@tanstack/react-query").UseQueryResult<
    {
      classifier_enabled: boolean;
      categories: import("@/api/endpoints/networkAlerts").AlertCategory[];
    },
    Error
  >;
  hasCategories: boolean | undefined;
}) {
  if (watch === "website")
    return (
      <div className="min-w-44 flex-1 space-y-2">
        <label htmlFor={domainId} className="text-sm font-medium">
          Website
        </label>
        <Input
          id={domainId}
          value={domain}
          onChange={(event) => setDomain(event.target.value)}
          placeholder="example.com"
          maxLength={253}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          required
          autoFocus
        />
      </div>
    );
  return (
    <div className="min-w-44 flex-1 space-y-2">
      <label htmlFor={categoryId} className="text-sm font-medium">
        Category
      </label>
      <Select
        value={category}
        onValueChange={(value) => setCategory(value ?? "")}
        disabled={
          categories.isPending ||
          categories.isError ||
          !categories.data?.classifier_enabled ||
          !hasCategories
        }
      >
        <SelectTrigger id={categoryId}>
          <SelectValue
            placeholder={
              categories.isPending
                ? "Loading…"
                : categories.isError
                  ? "Couldn’t load categories"
                  : !categories.data?.classifier_enabled
                    ? "Categories aren’t ready"
                    : !hasCategories
                      ? "No categories available"
                      : "Choose category"
            }
          />
        </SelectTrigger>
        <SelectContent>
          {categories.data?.categories
            .filter((row) => row.enabled)
            .map((row) => (
              <SelectItem key={row.key} value={row.key}>
                {row.label}
              </SelectItem>
            ))}
        </SelectContent>
      </Select>
      {categories.isError && (
        <Button type="button" variant="ghost" size="sm" onClick={() => void categories.refetch()}>
          Retry categories
        </Button>
      )}
      {!categories.isPending && !categories.isError && !categories.data?.classifier_enabled ? (
        <Link
          to="/network/blocking"
          className="block text-sm text-primary underline underline-offset-4"
        >
          Set up website categories
        </Link>
      ) : null}
    </div>
  );
}

function SavedAlertRules({
  rules,
  devices,
  pending,
  toggle,
  self,
  canNotify,
  notification,
  remove,
  setDeleting,
}: {
  rules: import("@tanstack/react-query").UseQueryResult<
    { rules: NetworkAlertRule[]; limit: number },
    Error
  >;
  devices: import("@tanstack/react-query").UseQueryResult<
    { devices: import("../../../api/types").NetworkDevice[] },
    Error
  >;
  pending: boolean;
  toggle: import("@tanstack/react-query").UseMutationResult<
    NetworkAlertRule,
    Error,
    { rule: NetworkAlertRule; enabled: boolean },
    unknown
  >;
  self: import("@tanstack/react-query").UseQueryResult<{ binding_id: string | null }, Error>;
  canNotify: boolean;
  notification: import("@tanstack/react-query").UseMutationResult<
    NetworkAlertRule,
    Error,
    { rule: NetworkAlertRule; permission?: Promise<NotificationPermission> },
    unknown
  >;
  remove: import("@tanstack/react-query").UseMutationResult<
    { deleted: boolean },
    Error,
    NetworkAlertRule,
    unknown
  >;
  setDeleting: import("react").Dispatch<import("react").SetStateAction<NetworkAlertRule | null>>;
}) {
  return (
    <section aria-label="Saved alerts" className="space-y-3">
      <h2 className="font-medium">Saved alerts</h2>
      {rules.isPending ? (
        <Spinner />
      ) : rules.isError ? (
        <LoadFailedCard message="Couldn’t load alert rules." onRetry={() => void rules.refetch()} />
      ) : !rules.data?.rules.length ? (
        <p className="py-4 text-sm text-muted-foreground">Add a website or category to watch.</p>
      ) : (
        <ul className="divide-y divide-border rounded-xl border border-border">
          {rules.data.rules.map((rule) => (
            <li key={rule.id} className="flex items-center gap-3 p-3">
              <Bell className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
              <div className="min-w-0 flex-1">
                <p className="truncate text-sm font-medium">{rule.settings.name}</p>
                <p className="truncate text-xs text-muted-foreground">
                  {rule.settings.name !== conditionText(rule) ? `${conditionText(rule)} / ` : ""}
                  {rule.settings.scope.kind === "household"
                    ? "All devices"
                    : (devices.data?.devices.find(
                        (row) =>
                          rule.settings.scope.kind === "device" &&
                          row.id === rule.settings.scope.device_id,
                      )?.label ?? "Selected device")}
                </p>
              </div>
              <Switch
                aria-label={`Enable ${rule.settings.name}`}
                checked={rule.settings.enabled}
                disabled={pending}
                onCheckedChange={(enabled) => toggle.mutate({ rule, enabled })}
              />
              <Button
                variant="ghost"
                size="icon"
                aria-label={`${self.data?.binding_id && rule.settings.recipient_binding_ids.includes(self.data.binding_id) ? "Stop notifying me for" : "Notify me for"} ${rule.settings.name}`}
                aria-pressed={Boolean(
                  self.data?.binding_id &&
                  rule.settings.recipient_binding_ids.includes(self.data.binding_id),
                )}
                title={
                  self.data?.binding_id &&
                  rule.settings.recipient_binding_ids.includes(self.data.binding_id)
                    ? "Stop notifying me"
                    : "Notify me"
                }
                disabled={
                  pending ||
                  self.isPending ||
                  self.isError ||
                  (!canNotify &&
                    !(
                      self.data?.binding_id &&
                      rule.settings.recipient_binding_ids.includes(self.data.binding_id)
                    ))
                }
                onClick={() => {
                  notification.reset();
                  const enabled =
                    self.data?.binding_id &&
                    rule.settings.recipient_binding_ids.includes(self.data.binding_id);
                  notification.mutate({
                    rule,
                    permission: enabled ? undefined : Notification.requestPermission(),
                  });
                }}
              >
                {self.data?.binding_id &&
                rule.settings.recipient_binding_ids.includes(self.data.binding_id) ? (
                  <BellRing className="size-4" aria-hidden="true" />
                ) : (
                  <Bell className="size-4 text-muted-foreground" aria-hidden="true" />
                )}
              </Button>
              <Button
                variant="ghost"
                size="icon"
                aria-label={`Delete ${rule.settings.name}`}
                disabled={pending}
                onClick={() => {
                  remove.reset();
                  setDeleting(rule);
                }}
              >
                <Trash2 className="size-4" aria-hidden="true" />
              </Button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function AlertHistorySection({
  history,
  cursor,
  setCursor,
}: {
  history: import("@tanstack/react-query").UseQueryResult<
    {
      rows: import("@/api/endpoints/networkAlerts").AlertHistoryRow[];
      next: AlertCursor | null;
      storage?: {
        skipped_observations: number;
        skipped_saturated: boolean;
        last_skipped_at: string | null;
      };
    },
    Error
  >;
  cursor: AlertCursor | null;
  setCursor: import("react").Dispatch<import("react").SetStateAction<AlertCursor | null>>;
}) {
  return (
    <section aria-label="Recent alert matches" className="space-y-3">
      <div className="flex items-center justify-between gap-3">
        <h2 className="font-medium">Recent matches</h2>
        {(history.data?.storage?.skipped_observations ?? 0) > 0 && (
          <span className="flex items-center gap-1 text-sm text-muted-foreground">
            {history.data?.storage?.skipped_saturated ? "At least " : ""}
            {history.data?.storage?.skipped_observations.toLocaleString()} checks skipped
            <HelpTip>
              Alert storage was full for these observations. Query logging continued; skipped
              observations won’t create alerts later.
            </HelpTip>
          </span>
        )}
      </div>
      {history.isPending ? (
        <Spinner />
      ) : history.isError ? (
        <LoadFailedCard
          message="Couldn’t load alert history."
          onRetry={() => void history.refetch()}
        />
      ) : !history.data?.rows.length ? (
        <p className="py-6 text-sm text-muted-foreground">No matches reported in this view.</p>
      ) : (
        <div className="overflow-x-auto rounded-xl border border-border">
          <table className="w-full text-left text-sm">
            <thead className="bg-muted/30 text-xs text-muted-foreground">
              <tr>
                {["When", "Website", "Result", "Alert", "Notification"].map((label) => (
                  <th key={label} scope="col" className="px-3 py-2 font-medium">
                    {label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {history.data.rows.map((row) =>
                row.state === "unreadable" ? (
                  <tr key={row.id}>
                    <td colSpan={5} className="px-3 py-3 text-muted-foreground">
                      Details unavailable
                    </td>
                  </tr>
                ) : (
                  <tr key={row.history.id} className="border-t border-border/60">
                    <td className="px-3 py-3 whitespace-nowrap text-muted-foreground">
                      <TimeAgo iso={row.history.observed_at} />
                    </td>
                    <td className="px-3 py-3 break-all">{row.history.observation.host}</td>
                    <td className="px-3 py-3">
                      {row.history.decision === "blocked"
                        ? "Blocked"
                        : row.history.decision === "allowed"
                          ? "Allowed"
                          : "Unknown"}
                    </td>
                    <td className="px-3 py-3">{row.history.rule_name}</td>
                    <td
                      className="px-3 py-3 text-muted-foreground"
                      title="Push-service acceptance does not confirm browser or OS display."
                    >
                      {deliveryLabel(row.history.delivery)}
                    </td>
                  </tr>
                ),
              )}
            </tbody>
          </table>
        </div>
      )}
      <div className="flex justify-end gap-2">
        {cursor && (
          <Button variant="outline" onClick={() => setCursor(null)}>
            Latest
          </Button>
        )}
        {history.data?.next && (
          <Button variant="outline" onClick={() => setCursor(history.data!.next)}>
            Older
          </Button>
        )}
      </div>
    </section>
  );
}

function notificationDeliveryAvailable(
  capability: Awaited<ReturnType<typeof networkAlerts.capabilities>> | undefined,
) {
  return (
    isPushSupported() && Boolean(capability?.external_delivery_enabled && capability.public_key)
  );
}

function CreateAlertButton({
  pending,
  rules,
  watch,
  canWatchCategory,
  create,
}: {
  pending: boolean;
  rules: import("@tanstack/react-query").UseQueryResult<
    { rules: NetworkAlertRule[]; limit: number },
    Error
  >;
  watch: string;
  canWatchCategory: false | import("@/api/endpoints/networkAlerts").AlertCategory | undefined;
  create: import("@tanstack/react-query").UseMutationResult<
    NetworkAlertRule,
    Error,
    { body: NetworkAlertSettings; permission?: Promise<NotificationPermission> },
    unknown
  >;
}) {
  return (
    <Button
      type="submit"
      disabled={
        pending ||
        !rules.data ||
        rules.data.rules.length >= rules.data.limit ||
        (watch === "category" && !canWatchCategory)
      }
    >
      {create.isPending ? <Spinner /> : <Bell className="size-4" aria-hidden="true" />} Save alert
    </Button>
  );
}

function AlertNotificationOption({
  canNotify,
  notifyMe,
  pending,
  setNotifyMe,
}: {
  canNotify: boolean;
  notifyMe: boolean;
  pending: boolean;
  setNotifyMe: import("react").Dispatch<import("react").SetStateAction<boolean>>;
}) {
  return (
    <label
      className="flex min-h-9 items-center gap-2 text-sm"
      title={
        canNotify
          ? "Notify this browser when the alert matches"
          : "Browser notifications are unavailable here"
      }
    >
      <input
        type="checkbox"
        checked={notifyMe}
        disabled={pending || !canNotify}
        onChange={(event) => setNotifyMe(event.target.checked)}
        className="size-4 accent-primary"
      />
      Notify me
    </label>
  );
}
