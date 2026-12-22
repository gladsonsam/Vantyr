import { useState } from "react";
import type {
  DnsDesiredView,
  DnsDeviceSettings,
  DnsSafeSearchSettings,
  NetworkDevice,
} from "@/api/types";
import { validateDnsDevice, type DnsFieldError } from "@/api/dnsManagementValidation";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { DevicePicker } from "./DevicePicker";
import type { DeviceOption } from "./deviceOptions";
import type { DnsEditor } from "./dnsEditor";
import { formOfSafeSearch, newSafeSearchForm } from "./dnsSafeSearchForm";
import { cleanLines, normalizeGroup } from "./dnsUpstreamForm";
import { GroupEditor } from "./DnsUpstreamsCard";
import { SafeSearchProviderControls } from "./SafeSearchProviderControls";
import { Choice, LinesRow, SettingRow, SwitchRow } from "./SettingRow";
import { DRAFT_STALE, ResetMenu, SettingsActionBar } from "./SettingsActionBar";
import { WithHouseholdDevices } from "./WithHouseholdDevices";

const NO_DEVICES: Record<string, DnsDeviceSettings> = {};

const defaults = (): DnsDeviceSettings => ({
  client_addresses: null,
  upstream_settings: null,
  filtering_enabled: true,
  log_queries: true,
  safe_search: null,
});

/** The settings as the server takes them: no blank lines, and ports filled in. */
function settingsOf(form: DnsDeviceSettings): DnsDeviceSettings {
  const addresses = cleanLines(form.client_addresses ?? []);
  return {
    ...form,
    client_addresses: addresses.length ? addresses : null,
    upstream_settings: form.upstream_settings
      ? { ...form.upstream_settings, primary: normalizeGroup(form.upstream_settings.primary) }
      : null,
  };
}

export function DnsDevicesCard({
  householdId,
  desired,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const savedMap = desired?.config.runtime.device_dns ?? NO_DEVICES;
  return (
    <WithHouseholdDevices title="Device" householdId={householdId} savedIds={Object.keys(savedMap)}>
      {(devices, options) => (
        <DeviceDnsCard devices={devices} options={options} savedMap={savedMap} editor={editor} />
      )}
    </WithHouseholdDevices>
  );
}

function DeviceDnsCard({
  devices,
  options,
  savedMap,
  editor,
}: {
  devices: NetworkDevice[];
  options: DeviceOption[];
  savedMap: Record<string, DnsDeviceSettings>;
  editor: DnsEditor;
}) {
  const [selected, setSelected] = useState("");
  const [draft, setDraft] = useState<{
    id: string;
    basis: number;
    settings: DnsDeviceSettings;
  } | null>(null);
  const id = draft?.id ?? (selected || options[0].id);
  const saved: DnsDeviceSettings | undefined = savedMap[id];
  const current = saved ?? defaults();
  const form = draft?.settings ?? current;
  const dirty = JSON.stringify(form) !== JSON.stringify(current);
  // The version the draft started from; saving against a newer one would undo someone's change.
  const basis = draft?.basis ?? editor.expectedVersion;
  const stale = basis !== editor.expectedVersion;
  const removed = !devices.some((d) => d.id === id);
  const locked = editor.busy || editor.conflict || removed;
  const settings = settingsOf(form);
  const errors = validateDnsDevice(settings);
  const save = async () => {
    if (await editor.run([{ op: "set_device_dns", device_id: id, settings }], basis))
      setDraft(null);
  };
  const reset = async () => {
    if (await editor.run([{ op: "reset_device_dns", device_id: id }], editor.expectedVersion))
      setDraft(null);
  };
  return (
    <SettingsSection
      title="Device"
      action={
        <>
          <DevicePicker
            options={options}
            value={id}
            // Another device is only one Save or Discard away, so a draft is never lost.
            disabled={dirty || editor.busy}
            onChange={(next) => {
              setSelected(next);
              setDraft(null);
            }}
          />
          {saved ? <ResetDevice editor={editor} onConfirm={reset} /> : null}
        </>
      }
    >
      <DeviceRows
        form={form}
        locked={locked}
        errors={draft ? errors : []}
        change={(patch) =>
          setDraft({
            id,
            basis,
            settings: { ...form, ...patch },
          })
        }
      />
      <SettingsActionBar
        dirty={dirty}
        warning={stale ? DRAFT_STALE : undefined}
        busy={editor.busy}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveDisabled={locked || stale || !dirty || errors.length > 0}
      />
    </SettingsSection>
  );
}

function ResetDevice({
  editor,
  onConfirm,
}: {
  editor: DnsEditor;
  onConfirm: () => Promise<unknown>;
}) {
  return (
    <ResetMenu
      name="this device"
      label="Reset to defaults"
      title="Reset this device’s DNS settings?"
      confirmLabel="Reset"
      disabled={editor.busy || editor.conflict}
      onConfirm={onConfirm}
    />
  );
}

function DeviceRows({
  form,
  locked,
  errors,
  change,
}: {
  form: DnsDeviceSettings;
  locked: boolean;
  errors: DnsFieldError[];
  change: (patch: Partial<DnsDeviceSettings>) => void;
}) {
  const own = form.upstream_settings;
  return (
    <>
      <SwitchRow
        label="Block lists"
        help="Household access rules still apply when this is off."
        disabled={locked}
        checked={form.filtering_enabled}
        onChange={(filtering_enabled) => change({ filtering_enabled })}
      />
      <SwitchRow
        label="Record in query log"
        disabled={locked}
        checked={form.log_queries}
        onChange={(log_queries) => change({ log_queries })}
      />
      <SafeSearchRows
        value={form.safe_search}
        locked={locked}
        onChange={(safe_search) => change({ safe_search })}
      />
      <SwitchRow
        label="Use household DNS servers"
        disabled={locked}
        checked={own === null}
        onChange={(inherit) =>
          change({
            upstream_settings: inherit
              ? null
              : {
                  primary: { mode: "plain", upstreams: [] },
                  routes: [],
                  fallback: null,
                  concurrency: 2,
                  strategy: "query_statistics",
                },
          })
        }
      />
      {own ? (
        <div className="px-5 py-4">
          <GroupEditor
            label="Device DNS servers"
            disabled={locked}
            value={own.primary}
            onChange={(primary) => change({ upstream_settings: { ...own, primary } })}
          />
        </div>
      ) : null}
      <LinesRow
        label="IP addresses"
        help="How the gateway recognises this device, one per line. Reserve the address on your router so it doesn’t change. Leave empty to use the address set on the gateway."
        placeholder={"192.168.1.25\n2001:db8::25"}
        disabled={locked}
        value={form.client_addresses ?? []}
        onChange={(lines) => change({ client_addresses: lines.length ? lines : null })}
      />
      {errors.length ? (
        <ul role="alert" className="space-y-1 px-5 py-3 text-sm text-destructive">
          {errors.map((e) => (
            <li key={`${e.path}:${e.message}`}>{e.message}</li>
          ))}
        </ul>
      ) : null}
    </>
  );
}

const SAFE_SEARCH = [
  { value: "default", label: "Household default" },
  { value: "on", label: "On" },
  { value: "off", label: "Off" },
] as const;

function SafeSearchRows({
  value,
  locked,
  onChange,
}: {
  value: DnsSafeSearchSettings | null;
  locked: boolean;
  onChange: (next: DnsSafeSearchSettings | null) => void;
}) {
  const own = value?.enabled ? "on" : "off";
  return (
    <>
      <SettingRow label="Safe search">
        <Choice<"default" | "on" | "off">
          label="Safe search"
          className="md:w-48"
          options={SAFE_SEARCH}
          disabled={locked}
          value={value === null ? "default" : own}
          onChange={(next) =>
            onChange(
              next === "default"
                ? null
                : { ...(value ?? newSafeSearchForm()), enabled: next === "on" },
            )
          }
        />
      </SettingRow>
      {value?.enabled ? (
        <SafeSearchProviderControls
          form={formOfSafeSearch(value)}
          locked={locked}
          change={(patch) => onChange({ ...value, ...patch })}
        />
      ) : null}
    </>
  );
}
