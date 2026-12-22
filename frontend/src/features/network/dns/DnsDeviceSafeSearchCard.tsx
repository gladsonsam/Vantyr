import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { validateDnsSafeSearch } from "@/api/dnsManagementValidation";
import type { DnsDesiredView, DnsSafeSearchSettings, NetworkDevice } from "@/api/types";
import { SectionEmpty } from "@/components/common/SectionCard";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { DevicePicker } from "./DevicePicker";
import type { DeviceOption } from "./deviceOptions";
import type { DnsEditor } from "./dnsEditor";
import {
  formOfSafeSearch,
  newSafeSearchForm,
  safeSearchOf,
  sameSafeSearchForm,
  type SafeSearchForm,
} from "./dnsSafeSearchForm";
import { SafeSearchProviderControls } from "./SafeSearchProviderControls";
import { SwitchRow } from "./SettingRow";
import { DRAFT_OVERWRITES, ResetMenu, SettingsActionBar } from "./SettingsActionBar";
import { WithHouseholdDevices } from "./WithHouseholdDevices";

const EMPTY_MAP: Record<string, DnsSafeSearchSettings> = {};

/**
 * Per-device SafeSearch, for a server that has no other per-device DNS settings. Targets come only from
 * the household's devices. Save sends exactly one `set_device_safe_search` and the reset exactly one
 * `reset_device_safe_search`. There is one draft, and it holds the device until it is saved or discarded.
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
  return (
    <WithHouseholdDevices title="Safe search" householdId={householdId} savedIds={Object.keys(map)}>
      {(devices, options) => (
        <DeviceSafeSearch devices={devices} options={options} map={map} editor={editor} />
      )}
    </WithHouseholdDevices>
  );
}

/** The device being edited, else the one picked, else the first with its own settings. */
function shownDevice(
  editing: string | undefined,
  selected: string | null,
  options: DeviceOption[],
  managed: string[],
): string {
  if (editing) return editing;
  const picked = options.find((option) => option.id === selected)?.id;
  return picked ?? managed.sort()[0] ?? options[0].id;
}

function DeviceSafeSearch({
  devices,
  options,
  map,
  editor,
}: {
  devices: NetworkDevice[];
  options: DeviceOption[];
  map: Record<string, DnsSafeSearchSettings>;
  editor: DnsEditor;
}) {
  const version = editor.expectedVersion;
  const [selected, setSelected] = useState<string | null>(null);
  const [draft, setDraft] = useState<{
    deviceId: string;
    form: SafeSearchForm;
    basis: number;
  } | null>(null);
  const id = shownDevice(draft?.deviceId, selected, options, Object.keys(map));

  const saved: DnsSafeSearchSettings | undefined = map[id];
  const savedForm = saved ? formOfSafeSearch(saved) : null;
  const form = draft?.form ?? savedForm;
  const dirty =
    draft !== null && (savedForm === null || !sameSafeSearchForm(draft.form, savedForm));
  const locked = editor.conflict || editor.busy;
  const readOnly = locked || !devices.some((device) => device.id === id);
  const errors = form ? validateDnsSafeSearch(safeSearchOf(form), "safe_search") : [];
  const change = (patch: Partial<SafeSearchForm>) =>
    setDraft({
      deviceId: id,
      form: { ...(form ?? newSafeSearchForm()), ...patch },
      basis: draft?.basis ?? version,
    });
  const save = async () => {
    if (!form) return;
    const ok = await editor.run(
      [{ op: "set_device_safe_search", device_id: id, safe_search: safeSearchOf(form) }],
      version,
    );
    if (ok) setDraft(null);
  };
  const reset = async () => {
    if (await editor.run([{ op: "reset_device_safe_search", device_id: id }], version)) {
      setDraft(null);
      setSelected(null);
    }
  };

  return (
    <SettingsSection
      title="Safe search"
      action={
        <>
          <DevicePicker
            options={options}
            value={id}
            disabled={dirty || locked}
            onChange={(next) => {
              setDraft(null);
              setSelected(next);
            }}
          />
          <FollowOrCustomise
            customised={saved !== undefined}
            locked={locked}
            canCustomise={!readOnly && !dirty}
            onReset={reset}
            onCustomise={() => change({})}
          />
        </>
      }
    >
      <SafeSearchRows form={form} locked={readOnly} change={change} />
      {errors[0] ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {errors[0].message}
        </p>
      ) : null}
      <SettingsActionBar
        dirty={dirty}
        warning={dirty && draft.basis !== version ? DRAFT_OVERWRITES : undefined}
        busy={locked}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveDisabled={!dirty || errors.length > 0 || readOnly}
      />
    </SettingsSection>
  );
}

function FollowOrCustomise({
  customised,
  locked,
  canCustomise,
  onReset,
  onCustomise,
}: {
  customised: boolean;
  locked: boolean;
  canCustomise: boolean;
  onReset: () => Promise<unknown>;
  onCustomise: () => void;
}) {
  if (customised)
    return (
      <ResetMenu
        name="this device"
        label="Use household default"
        title="Use the household default for this device?"
        confirmLabel="Use default"
        disabled={locked}
        onConfirm={onReset}
      />
    );
  return (
    <Button size="sm" variant="outline" disabled={!canCustomise} onClick={onCustomise}>
      Customise
    </Button>
  );
}

function SafeSearchRows({
  form,
  locked,
  change,
}: {
  /** Null while the device follows the household. */
  form: SafeSearchForm | null;
  locked: boolean;
  change: (patch: Partial<SafeSearchForm>) => void;
}) {
  if (!form) return <SectionEmpty>Using the household default</SectionEmpty>;
  return (
    <>
      <SwitchRow
        label="Filter search results"
        disabled={locked}
        checked={form.enabled}
        onChange={(enabled) => change({ enabled })}
      />
      {form.enabled ? (
        <SafeSearchProviderControls form={form} locked={locked} change={change} />
      ) : null}
    </>
  );
}
