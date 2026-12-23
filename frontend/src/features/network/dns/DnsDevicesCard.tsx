import { useState } from "react";
import { ArrowLeft, ChevronRight, Plus } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import type { DnsDesiredView, DnsDeviceSettings, DnsSafeSearchSettings } from "@/api/types";
import { validateDnsDevice, type DnsFieldError } from "@/api/dnsManagementValidation";
import { SectionEmpty } from "@/components/common/SectionCard";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { deviceDnsSummary, type DeviceOption } from "./deviceOptions";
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

/** The devices with their own DNS settings, and the form for one of them. */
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
  const [open, setOpen] = useState<string | null>(null);
  return (
    <WithHouseholdDevices
      title="Devices with their own settings"
      householdId={householdId}
      savedIds={Object.keys(savedMap)}
    >
      {(devices, options) => {
        const option = options.find(({ id }) => id === open);
        return option ? (
          <DeviceDnsCard
            key={option.id}
            device={option}
            removed={!devices.some((device) => device.id === option.id)}
            saved={savedMap[option.id]}
            editor={editor}
            onClose={() => setOpen(null)}
          />
        ) : (
          <DeviceList options={options} savedMap={savedMap} onOpen={setOpen} />
        );
      }}
    </WithHouseholdDevices>
  );
}

function DeviceList({
  options,
  savedMap,
  onOpen,
}: {
  options: DeviceOption[];
  savedMap: Record<string, DnsDeviceSettings>;
  onOpen: (id: string) => void;
}) {
  const others = options.filter(({ id }) => !savedMap[id]);
  return (
    <SettingsSection
      title="Devices with their own settings"
      action={
        others.length ? (
          <DropdownMenu>
            <DropdownMenuTrigger render={<Button size="sm" />}>
              <Plus /> Add device settings
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="max-h-80 w-60">
              {others.map(({ id, label }) => (
                <DropdownMenuItem key={id} onClick={() => onOpen(id)}>
                  <span className="truncate">{label}</span>
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        ) : null
      }
    >
      {others.length === options.length ? (
        <SectionEmpty>Every device uses the household settings</SectionEmpty>
      ) : null}
      {options.map(({ id, label }) => {
        const settings = savedMap[id];
        return settings ? (
          <button
            key={id}
            type="button"
            onClick={() => onOpen(id)}
            className="flex w-full items-center gap-4 px-5 py-3.5 text-left text-sm outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
          >
            <span className="min-w-0 flex-1 truncate font-medium">{label}</span>
            <span className="min-w-0 truncate text-muted-foreground">
              {deviceDnsSummary(settings)}
            </span>
            <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
          </button>
        ) : null;
      })}
    </SettingsSection>
  );
}

function DeviceDnsCard({
  device,
  removed,
  saved,
  editor,
  onClose,
}: {
  device: DeviceOption;
  /** Its settings are still saved, but the device is gone. */
  removed: boolean;
  saved: DnsDeviceSettings | undefined;
  editor: DnsEditor;
  onClose: () => void;
}) {
  const [draft, setDraft] = useState<{ basis: number; settings: DnsDeviceSettings } | null>(null);
  const current = saved ?? defaults();
  const form = draft?.settings ?? current;
  const dirty = JSON.stringify(form) !== JSON.stringify(current);
  // The version the draft started from; saving against a newer one would undo someone's change.
  const basis = draft?.basis ?? editor.expectedVersion;
  const stale = basis !== editor.expectedVersion;
  const locked = editor.busy || editor.conflict || removed;
  const settings = settingsOf(form);
  const errors = validateDnsDevice(settings);
  const save = async () => {
    if (await editor.run([{ op: "set_device_dns", device_id: device.id, settings }], basis))
      setDraft(null);
  };
  const reset = async () => {
    const operation = { op: "reset_device_dns", device_id: device.id } as const;
    if (await editor.run([operation], editor.expectedVersion)) onClose();
  };
  return (
    <div className="space-y-4">
      <Button
        variant="ghost"
        size="sm"
        className="-ml-2.5"
        // Leaving is only one Save or Discard away, so a draft is never lost.
        disabled={dirty || editor.busy}
        onClick={onClose}
      >
        <ArrowLeft /> Devices
      </Button>
      <SettingsSection
        title={device.label}
        action={saved ? <ResetDevice editor={editor} onConfirm={reset} /> : null}
      >
        <DeviceRows
          form={form}
          locked={locked}
          errors={draft ? errors : []}
          change={(patch) => setDraft({ basis, settings: { ...form, ...patch } })}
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
    </div>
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
        label="Record in the DNS log"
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
