import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ShieldCheck } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { validateDnsSafeSearch } from "@/api/dnsManagementValidation";
import { networkQueries } from "@/api/queries/network";
import type { DnsDesiredView, DnsSafeSearchSettings } from "@/api/types";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { HoldAction } from "@/features/network/gateways/HoldAction";
import { errorAt, type DnsEditor } from "./dnsEditor";
import {
  formOfSafeSearch,
  newSafeSearchForm,
  safeSearchOf,
  sameSafeSearchForm,
  type SafeSearchForm,
} from "./dnsSafeSearchForm";
import { SafeSearchProviderControls } from "./SafeSearchProviderControls";
import { SettingRow } from "./SettingRow";

const EMPTY_MAP: Record<string, DnsSafeSearchSettings> = {};

interface DeviceOption {
  id: string;
  label: string;
  stale: boolean;
}

/**
 * One managed SafeSearch policy for an EXISTING device in this household's inventory. Targets come
 * only from the inventory query: this control never takes a typed address, a person, or creates a
 * device. Save sends exactly one narrow `set_device_safe_search` and Restore exactly one
 * `reset_device_safe_search`, through the shared editor so the PATCH route, grant, CSRF and version
 * check stay identical to every other DNS write. There is one active draft; changing the selected
 * device while it has unsaved changes is blocked until Save or Discard.
 */
export function DnsDeviceSafeSearchCard({
  householdId,
  desired,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const map = desired?.config.runtime.device_safe_search ?? EMPTY_MAP;
  const entries = useMemo(
    () => Object.entries(map).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
    [map],
  );
  const inventory = useQuery(networkQueries.devices(householdId));
  const devices = useMemo(() => inventory.data?.devices ?? [], [inventory.data]);

  const options = useMemo<DeviceOption[]>(() => {
    const inventoryIds = new Set(devices.map((d) => d.id));
    const live = devices
      .map((d) => ({ id: d.id, label: d.label, stale: false }))
      .sort((a, b) => a.label.localeCompare(b.label));
    // A saved key that is no longer in inventory is NOT dropped and NOT turned into a new device.
    // It stays selectable by its UUID so its managed policy can still be viewed and removed.
    const stale = entries
      .filter(([id]) => !inventoryIds.has(id))
      .map(([id]) => ({ id, label: id, stale: true }));
    return [...live, ...stale];
  }, [devices, entries]);
  const staleCount = options.filter((o) => o.stale).length;

  const version = editor.expectedVersion;
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draft, setDraft] = useState<{
    deviceId: string;
    form: SafeSearchForm;
    basis: number;
  } | null>(null);

  // A null selection means "not chosen yet". Derive the first managed entry (or first inventory
  // device) during render, so loading never writes state and no pending draft can be discarded.
  const firstDeviceId = inventory.isPending
    ? null
    : ([...devices].sort((a, b) => a.label.localeCompare(b.label))[0]?.id ?? null);
  const selectedOption = options.find((option) => option.id === selectedId);
  const activeId = draft?.deviceId ?? selectedOption?.id ?? entries[0]?.[0] ?? firstDeviceId;
  const editableTarget = activeId !== null && devices.some((device) => device.id === activeId);

  const saved = activeId !== null ? map[activeId] : undefined;
  const managed = saved !== undefined;
  const form = draft?.form ?? (saved !== undefined ? formOfSafeSearch(saved) : null);
  const dirty =
    draft !== null &&
    (saved === undefined || !sameSafeSearchForm(draft.form, formOfSafeSearch(saved)));
  const moved = dirty && draft.basis !== version;
  const locked = editor.conflict || editor.busy;
  const errors = useMemo(
    () => (form ? validateDnsSafeSearch(safeSearchOf(form), "safe_search") : []),
    [form],
  );
  const err = (key: string) => errorAt(errors, `safe_search.${key}`);
  const change = (patch: Partial<SafeSearchForm>) => {
    if (activeId === null || !editableTarget) return;
    setDraft({
      deviceId: activeId,
      form: { ...(form ?? newSafeSearchForm()), ...patch },
      basis: draft?.basis ?? version,
    });
  };

  // A dirty draft is never silently thrown away by moving to another device.
  const select = (next: string | null) => {
    if (next === null || dirty || locked) return;
    setDraft(null);
    setSelectedId(next);
  };

  const save = async () => {
    if (!form || activeId === null || !editableTarget) return;
    const ok = await editor.run(
      [{ op: "set_device_safe_search", device_id: activeId, safe_search: safeSearchOf(form) }],
      version,
    );
    if (ok) setDraft(null);
  };
  const reset = async () => {
    if (activeId === null) return;
    const ok = await editor.run([{ op: "reset_device_safe_search", device_id: activeId }], version);
    if (ok) {
      setDraft(null);
      setSelectedId(null);
    }
  };

  return (
    <SettingsSection
      title="Device safe search"
      icon={<ShieldCheck />}
      help="Manage SafeSearch for a device that already exists in this household's inventory. A managed device policy replaces that device's whole provider policy and overrides the global default for that device only; other devices are unchanged, and removing the global default leaves these entries untouched. Saving records desired state, not proof of application, and gateway status is the authority on what was applied. Every receiving worker must already have the device's UUID in its own operator configuration: a missing local target makes that worker reject its whole candidate and keep its last known good settings with an apply error. Nothing here reads a local policy, infers an address or person, or guarantees that every gateway applied the change."
    >
      {
        <DeviceSafeSearchInventory
          inventory={inventory}
          options={options}
          activeId={activeId}
          select={select}
          dirty={dirty}
          locked={locked}
          staleCount={staleCount}
          form={form}
          editableTarget={editableTarget}
          change={change}
          saved={saved}
          desired={desired}
          err={err}
          moved={moved}
          version={version}
          draft={draft}
          managed={managed}
          setDraft={setDraft}
          reset={reset}
          errors={errors}
          save={save}
        />
      }
    </SettingsSection>
  );
}

function DeviceSafeSearchPolicy({
  form,
  locked,
  editableTarget,
  change,
  saved,
  desired,
  err,
  moved,
  version,
  draftBasis,
  managed,
  dirty,
  setDraft,
  reset,
  errors,
  save,
}: {
  form: SafeSearchForm | null;
  locked: boolean;
  editableTarget: boolean;
  change: (patch: Partial<SafeSearchForm>) => void;
  saved: DnsSafeSearchSettings | undefined;
  desired: DnsDesiredView | null;
  err: (key: string) => string | null;
  moved: boolean;
  version: number;
  draftBasis: number | undefined;
  managed: boolean;
  dirty: boolean;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{ deviceId: string; form: SafeSearchForm; basis: number } | null>
  >;
  reset: () => Promise<void>;
  errors: import("@/api/dnsManagementValidation").DnsFieldError[];
  save: () => Promise<void>;
}) {
  if (form === null)
    return (
      <SettingRow
        label="Managed policy"
        description="Not managed from here"
        help="The worker keeps whatever this device has configured locally, or inherits the global default when no local policy was captured. That value is not read or shown here, so an unmanaged device is not the same as a saved off policy."
      >
        <div className="flex flex-wrap items-center justify-end gap-3">
          <span
            className="max-w-md text-right text-[0.8125rem] text-muted-foreground"
            role="status"
          >
            This device is not managed from here. Managing it saves a new policy for this device
            only; the global default still applies to every other device.
          </span>
          <Button size="sm" disabled={locked || !editableTarget} onClick={() => change({})}>
            Manage this device
          </Button>
        </div>
      </SettingRow>
    );
  return (
    <>
      {saved === undefined ? (
        <SettingRow label="New device policy">
          <p className="text-right text-[0.8125rem] text-muted-foreground">
            These are proposed values to save, not a reading of the device's local setting.
            {desired === null ? " Saving creates the first configuration with this policy." : ""}
          </p>
        </SettingRow>
      ) : null}
      <SettingRow
        label="Manage safe search for this device"
        help="Turning this off keeps an explicit managed-off policy for this device; it is still a managed entry. Use Restore device local setting to remove the entry entirely, so the worker uses its own local policy or inherits the global default."
      >
        <Switch
          aria-label="Manage safe search for this device"
          disabled={locked || !editableTarget}
          checked={form.enabled}
          onCheckedChange={(enabled) => change({ enabled })}
        />
      </SettingRow>
      <SafeSearchProviderControls
        form={form}
        locked={locked || !editableTarget}
        change={change}
        googleHelp="This device policy asks the gateway to return safe-search results for Google. These switches stay set while the policy is off; changing them always needs Save."
        bingHelp="This device policy asks the gateway to return safe-search results for Bing. These switches stay set while the policy is off; changing them always needs Save."
        youtubeHelp="This device policy asks the gateway to use this YouTube Restricted Mode. It overrides the global default for this device only."
      />
      {err("enabled") || err("google") || err("bing") || err("youtube") ? (
        <p role="alert" className="px-5 py-3 text-right text-xs text-destructive">
          {err("enabled") ?? err("google") ?? err("bing") ?? err("youtube")}
        </p>
      ) : null}
      <DeviceSafeSearchActions
        moved={moved}
        version={version}
        draftBasis={draftBasis}
        managed={managed}
        dirty={dirty}
        locked={locked}
        setDraft={setDraft}
        desired={desired}
        reset={reset}
        errors={errors}
        editableTarget={editableTarget}
        save={save}
      />
    </>
  );
}

function DeviceSafeSearchInventory({
  inventory,
  options,
  activeId,
  select,
  dirty,
  locked,
  staleCount,
  form,
  editableTarget,
  change,
  saved,
  desired,
  err,
  moved,
  version,
  draft,
  managed,
  setDraft,
  reset,
  errors,
  save,
}: {
  inventory: import("@tanstack/react-query").UseQueryResult<
    { devices: import("@/api/types").NetworkDevice[] },
    Error
  >;
  options: DeviceOption[];
  activeId: string;
  select: (next: string | null) => void;
  dirty: boolean;
  locked: boolean;
  staleCount: number;
  form: SafeSearchForm | null;
  editableTarget: boolean;
  change: (patch: Partial<SafeSearchForm>) => void;
  saved: DnsSafeSearchSettings | undefined;
  desired: DnsDesiredView | null;
  err: (key: string) => string | null;
  moved: boolean;
  version: number;
  draft: { deviceId: string; form: SafeSearchForm; basis: number } | null;
  managed: boolean;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{ deviceId: string; form: SafeSearchForm; basis: number } | null>
  >;
  reset: () => Promise<void>;
  errors: import("@/api/dnsManagementValidation").DnsFieldError[];
  save: () => Promise<void>;
}) {
  if (inventory.isPending)
    return (
      <SettingRow label="Device" description="Loading this household's inventory…">
        <span className="text-sm text-muted-foreground">Loading…</span>
      </SettingRow>
    );
  if (inventory.isError)
    return (
      <SettingRow
        label="Device"
        description="The inventory could not be loaded, so no device can be chosen here."
      >
        <Button size="sm" variant="outline" onClick={() => void inventory.refetch()}>
          Retry
        </Button>
      </SettingRow>
    );
  if (options.length === 0)
    return (
      <SettingRow
        label="Device"
        description="This household has no inventory devices yet. A managed entry needs an existing device UUID; none can be chosen here."
      >
        <span className="text-sm text-muted-foreground">No device targets</span>
      </SettingRow>
    );
  return (
    <>
      <SettingRow
        label="Device"
        description="Choose an inventory device. An entry whose device was deleted from inventory stays listed by UUID so it can be removed."
        help="Targets are inventory device UUIDs only. This control never invents a device or maps an address or person to one."
      >
        <Select value={activeId} onValueChange={select} disabled={dirty || locked}>
          <SelectTrigger aria-label="Managed device" className="w-72">
            <SelectValue placeholder="Choose device" />
          </SelectTrigger>
          <SelectContent>
            {options.map((option) => (
              <SelectItem key={option.id} value={option.id}>
                {option.stale ? `${option.label} (no longer in inventory)` : option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </SettingRow>
      {dirty ? (
        <SettingRow label="Unsaved changes">
          <p className="max-w-xl text-right text-[0.8125rem] text-muted-foreground">
            Save or discard your changes before choosing another device. The selection is held so
            nothing is lost silently.
          </p>
        </SettingRow>
      ) : null}
      {staleCount > 0 ? (
        <SettingRow label="Removed devices">
          <p className="max-w-xl text-right text-[0.8125rem] text-muted-foreground">
            {staleCount} managed {staleCount === 1 ? "entry" : "entries"} no longer match an
            inventory device. Each stays saved under its UUID until you restore it; the server
            checks only the entries that remain.
          </p>
        </SettingRow>
      ) : null}
      {
        <DeviceSafeSearchPolicy
          form={form}
          locked={locked}
          editableTarget={editableTarget}
          change={change}
          saved={saved}
          desired={desired}
          err={err}
          moved={moved}
          version={version}
          draftBasis={draft?.basis}
          managed={managed}
          dirty={dirty}
          setDraft={setDraft}
          reset={reset}
          errors={errors}
          save={save}
        />
      }
    </>
  );
}

function DeviceSafeSearchActions({
  moved,
  version,
  draftBasis,
  managed,
  dirty,
  locked,
  setDraft,
  desired,
  reset,
  errors,
  editableTarget,
  save,
}: {
  moved: boolean;
  version: number;
  draftBasis: number | undefined;
  managed: boolean;
  dirty: boolean;
  locked: boolean;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{ deviceId: string; form: SafeSearchForm; basis: number } | null>
  >;
  desired: DnsDesiredView | null;
  reset: () => Promise<void>;
  errors: import("@/api/dnsManagementValidation").DnsFieldError[];
  editableTarget: boolean;
  save: () => Promise<void>;
}) {
  return (
    <div className="space-y-3 px-5 py-4">
      {moved ? (
        <p role="status" className="text-sm text-warning">
          The saved settings changed to v{version} after you started editing (from v{draftBasis}).
          Your edits are kept. Saving replaces this device's managed policy above.
        </p>
      ) : null}
      <p className="mr-auto max-w-2xl text-[0.8125rem] text-muted-foreground">
        {managed
          ? "Restore removes only this device's managed entry, so the worker uses its own local policy or inherits the global default. The global policy, cache, blocked answers, lists and every other device stay as they are."
          : "Save records the desired policy for this device. It is not proof the gateway applied it."}
      </p>
      <div className="flex flex-wrap items-center justify-end gap-3">
        {dirty ? (
          <Button variant="ghost" size="sm" disabled={locked} onClick={() => setDraft(null)}>
            Discard changes
          </Button>
        ) : null}
        {managed && desired ? (
          <HoldAction
            ariaLabel="Restore this device's local safe search setting"
            doneLabel="Restored"
            disabled={locked}
            onHold={() => void reset()}
          >
            Restore device local setting
          </HoldAction>
        ) : null}
        <Button
          size="sm"
          disabled={(!dirty && managed) || errors.length > 0 || locked || !editableTarget}
          onClick={() => void save()}
        >
          {moved ? `Save over v${version}` : managed ? "Save" : "Manage device"}
        </Button>
      </div>
    </div>
  );
}
