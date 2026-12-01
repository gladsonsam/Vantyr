import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Monitor } from "lucide-react";
import { Textarea } from "@vantyr/ui/components/textarea";
import { networkQueries } from "@/api/queries/network";
import type { DnsDesiredView, DnsDeviceSettings } from "@/api/types";
import { validateDnsDevice } from "@/api/dnsManagementValidation";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { SettingRow } from "./SettingRow";
import { GroupEditor } from "./DnsUpstreamsCard";
import { normalizeGroup } from "./dnsUpstreamForm";
import { SafeSearchProviderControls } from "./SafeSearchProviderControls";
import { formOfSafeSearch, newSafeSearchForm } from "./dnsSafeSearchForm";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";
import type { DnsEditor } from "./dnsEditor";

const defaults = (): DnsDeviceSettings => ({
  client_addresses: null,
  upstream_settings: null,
  filtering_enabled: true,
  log_queries: true,
  safe_search: null,
});
const selectClass = "h-9 max-w-full rounded-md border border-input bg-background px-3 text-sm";
export function DnsDevicesCard({
  householdId,
  desired,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const inventory = useQuery(networkQueries.devices(householdId));
  const savedMap = desired?.config.runtime.device_dns ?? {};
  const devices = inventory.data?.devices ?? [];
  const [selected, setSelected] = useState("");
  const [draft, setDraft] = useState<{
    id: string;
    basis: number;
    settings: DnsDeviceSettings;
  } | null>(null);
  const id = draft?.id ?? (selected || devices[0]?.id || Object.keys(savedMap)[0] || "");
  const saved = savedMap[id];
  const form = draft?.settings ?? saved ?? defaults();
  const dirty =
    draft !== null && JSON.stringify(draft.settings) !== JSON.stringify(saved ?? defaults());
  const stale = draft !== null && draft.basis !== editor.expectedVersion;
  const missing = !devices.some((d) => d.id === id);
  const locked = editor.busy || editor.conflict || missing;
  const change = (patch: Partial<DnsDeviceSettings>) =>
    setDraft({
      id,
      basis: draft?.basis ?? editor.expectedVersion,
      settings: { ...form, ...patch },
    });
  const normalized = {
    ...form,
    upstream_settings: form.upstream_settings
      ? { ...form.upstream_settings, primary: normalizeGroup(form.upstream_settings.primary) }
      : null,
  };
  const errors = validateDnsDevice(normalized);
  const save = async () => {
    const settings = normalized;
    if (
      await editor.run(
        [{ op: "set_device_dns", device_id: id, settings }],
        draft?.basis ?? editor.expectedVersion,
      )
    )
      setDraft(null);
  };
  const reset = async () => {
    if (await editor.run([{ op: "reset_device_dns", device_id: id }], editor.expectedVersion))
      setDraft(null);
  };
  return (
    <SettingsSection
      title="Devices"
      icon={<Monitor />}
      help="IP addresses associate requests with a device. Use a fixed address or a DHCP reservation so that settings keep applying to the right device. Household access rules still apply."
    >
      <DeviceDnsSelector
        inventory={inventory}
        devices={devices}
        id={id}
        dirty={dirty}
        editor={editor}
        setSelected={setSelected}
        setDraft={setDraft}
        savedMap={savedMap}
      />
      {
        <DeviceDnsSettings
          id={id}
          locked={locked}
          form={form}
          change={change}
          draft={draft}
          errors={errors}
          dirty={dirty}
          saved={saved}
          stale={stale}
          editor={editor}
          setDraft={setDraft}
          save={save}
          reset={reset}
        />
      }
    </SettingsSection>
  );
}

function DeviceDnsSettings({
  id,
  locked,
  form,
  change,
  draft,
  errors,
  dirty,
  saved,
  stale,
  editor,
  setDraft,
  save,
  reset,
}: {
  id: string;
  locked: boolean;
  form: DnsDeviceSettings;
  change: (patch: Partial<DnsDeviceSettings>) => void;
  draft: { id: string; basis: number; settings: DnsDeviceSettings } | null;
  errors: import("@/api/dnsManagementValidation").DnsFieldError[];
  dirty: boolean;
  saved: DnsDeviceSettings;
  stale: boolean;
  editor: DnsEditor;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{
      id: string;
      basis: number;
      settings: DnsDeviceSettings;
    } | null>
  >;
  save: () => Promise<void>;
  reset: () => Promise<void>;
}) {
  if (id)
    return (
      <>
        <div className="space-y-2 px-5 py-4">
          <label className="text-sm font-medium" htmlFor="dns-client-addresses">
            IP addresses or networks
          </label>
          <Textarea
            id="dns-client-addresses"
            disabled={locked}
            value={form.client_addresses?.join("\n") ?? ""}
            placeholder={"192.168.1.25\n2001:db8::25"}
            onChange={(e) =>
              change({
                client_addresses: e.target.value.trim()
                  ? e.target.value
                      .split("\n")
                      .map((s) => s.trim())
                      .filter(Boolean)
                  : null,
              })
            }
          />
          <p className="text-xs text-muted-foreground">
            One per line. Leave blank to use an address mapping already configured on the gateway.
          </p>
        </div>
        <SettingRow label="Use household DNS servers">
          <Switch
            aria-label="Use household DNS servers"
            disabled={locked}
            checked={form.upstream_settings === null}
            onCheckedChange={(inherit) =>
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
        </SettingRow>
        {form.upstream_settings ? (
          <div className="px-5 py-4">
            <GroupEditor
              label="Device DNS servers"
              disabled={locked}
              value={form.upstream_settings.primary}
              onChange={(primary) =>
                change({ upstream_settings: { ...form.upstream_settings!, primary } })
              }
            />
          </div>
        ) : null}
        <SettingRow
          label="Use blocking lists"
          description="Household access rules remain active when list blocking is off."
        >
          <Switch
            aria-label="Use blocking lists"
            disabled={locked}
            checked={form.filtering_enabled}
            onCheckedChange={(filtering_enabled) => change({ filtering_enabled })}
          />
        </SettingRow>
        <SettingRow
          label="Save DNS activity"
          description="Include this device’s requests in the query log and DNS statistics."
        >
          <Switch
            aria-label="Save DNS activity"
            disabled={locked}
            checked={form.log_queries}
            onCheckedChange={(log_queries) => change({ log_queries })}
          />
        </SettingRow>
        <SettingRow
          label="Use default safe search"
          description="Use the device’s existing policy, or the household default."
        >
          <Switch
            aria-label="Use default safe search"
            disabled={locked}
            checked={form.safe_search === null}
            onCheckedChange={(inherit) =>
              change({ safe_search: inherit ? null : newSafeSearchForm() })
            }
          />
        </SettingRow>
        {form.safe_search ? (
          <>
            <SettingRow label="Safe search">
              <Switch
                aria-label="Device safe search"
                disabled={locked}
                checked={form.safe_search.enabled}
                onCheckedChange={(enabled) =>
                  change({ safe_search: { ...form.safe_search!, enabled } })
                }
              />
            </SettingRow>
            <SafeSearchProviderControls
              form={formOfSafeSearch(form.safe_search)}
              locked={locked || !form.safe_search.enabled}
              change={(patch) => change({ safe_search: { ...form.safe_search!, ...patch } })}
              googleHelp="Filters explicit Google search results."
              bingHelp="Filters explicit Bing search results."
              youtubeHelp="Applies to this device."
            />
          </>
        ) : null}
        {draft && errors.length ? (
          <ul className="space-y-1 px-5 py-3 text-sm text-destructive">
            {errors.map((e) => (
              <li key={`${e.path}:${e.message}`}>{e.message}</li>
            ))}
          </ul>
        ) : null}
        <DeviceDnsActions
          dirty={dirty}
          saved={saved}
          stale={stale}
          editor={editor}
          setDraft={setDraft}
          save={save}
          locked={locked}
          errors={errors}
          reset={reset}
        />
      </>
    );
  return null;
}

function DeviceDnsSelector({
  inventory,
  devices,
  id,
  dirty,
  editor,
  setSelected,
  setDraft,
  savedMap,
}: {
  inventory: import("@tanstack/react-query").UseQueryResult<
    { devices: import("@/api/types").NetworkDevice[] },
    Error
  >;
  devices: import("@/api/types").NetworkDevice[];
  id: string;
  dirty: boolean;
  editor: DnsEditor;
  setSelected: import("react").Dispatch<import("react").SetStateAction<string>>;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{
      id: string;
      basis: number;
      settings: DnsDeviceSettings;
    } | null>
  >;
  savedMap: Record<string, DnsDeviceSettings>;
}) {
  return (
    <SettingRow
      label="Device"
      description={
        inventory.isError
          ? "Could not load devices. Try again from the Devices page."
          : inventory.isPending
            ? "Loading devices…"
            : devices.length
              ? "Choose a device to configure."
              : "Add a device to your household first."
      }
    >
      <select
        aria-label="Device"
        className={selectClass}
        value={id}
        disabled={dirty || editor.busy || inventory.isPending}
        onChange={(e) => {
          setSelected(e.target.value);
          setDraft(null);
        }}
      >
        {!id ? <option value="">No devices</option> : null}
        {devices.map((d) => (
          <option key={d.id} value={d.id}>
            {d.label}
          </option>
        ))}
        {Object.keys(savedMap)
          .filter((key) => !devices.some((d) => d.id === key))
          .map((key) => (
            <option key={key} value={key}>
              {key} (removed device)
            </option>
          ))}
      </select>
    </SettingRow>
  );
}

function DeviceDnsActions({
  dirty,
  saved,
  stale,
  editor,
  setDraft,
  save,
  locked,
  errors,
  reset,
}: {
  dirty: boolean;
  saved: DnsDeviceSettings;
  stale: boolean;
  editor: DnsEditor;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{
      id: string;
      basis: number;
      settings: DnsDeviceSettings;
    } | null>
  >;
  save: () => Promise<void>;
  locked: boolean;
  errors: import("@/api/dnsManagementValidation").DnsFieldError[];
  reset: () => Promise<void>;
}) {
  return (
    <SettingsActionBar
      dirty={dirty}
      note={saved ? "Custom settings saved" : "Using gateway defaults"}
      warning={stale ? "Settings changed elsewhere. Discard this draft and try again." : undefined}
      busy={editor.busy}
      onDiscard={() => setDraft(null)}
      onSave={() => void save()}
      saveDisabled={locked || stale || !dirty || errors.length > 0}
      secondary={
        saved ? (
          <ConfirmButton
            label="Restore defaults"
            title="Restore device defaults?"
            body="Remove these overrides and restore the gateway’s original device settings."
            confirmLabel="Restore defaults"
            disabled={editor.busy || editor.conflict}
            onConfirm={reset}
          />
        ) : undefined
      }
    />
  );
}
