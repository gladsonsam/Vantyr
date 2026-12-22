import { useMemo, useState, type ReactNode } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { defaultDnsRuntime, validateDnsRuntime } from "@/api/dnsManagementValidation";
import { useClearDnsCache } from "@/api/queries/dnsManagement";
import type { DnsDesiredView, DnsSupportedView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useCacheClear, type CacheClear } from "@/features/network/dns-status/useCacheClear";
import { errorAt, type DnsEditor } from "./dnsEditor";
import { formOf, runtimeOf, sameForm, type DenyMode, type RuntimeForm } from "./dnsRuntimeForm";
import { Choice, MoreRows, NumberInput, SettingRow, SwitchRow } from "./SettingRow";
import { DRAFT_OVERWRITES, ResetMenu, SettingsActionBar } from "./SettingsActionBar";

const DENY_OPTIONS: { value: DenyMode; label: string }[] = [
  { value: "nxdomain", label: "Say it doesn’t exist" },
  { value: "refused", label: "Refuse to answer" },
  { value: "sinkhole", label: "Send to an address" },
];

interface Fields {
  form: RuntimeForm;
  locked: boolean;
  err: (path: string) => string | null;
  change: (patch: Partial<RuntimeForm>) => void;
}

/**
 * The server-managed cache and blocked-answer settings, saved as one whole runtime object against the
 * version loaded here. An unsaved draft survives a stale-version reload; saving it afterwards is a
 * deliberate overwrite of whatever was saved meanwhile.
 */
export function DnsRuntimeCard({
  householdId,
  desired,
  supported,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  supported: DnsSupportedView;
  editor: DnsEditor;
}) {
  const saved = useMemo(() => desired?.config.runtime ?? defaultDnsRuntime(), [desired]);
  const savedForm = useMemo(() => formOf(saved), [saved]);
  const version = editor.expectedVersion;
  const [draft, setDraft] = useState<{ form: RuntimeForm; basis: number } | null>(null);
  const form = draft?.form ?? savedForm;
  const dirty = draft !== null && !sameForm(draft.form, savedForm);
  const moved = dirty && draft.basis !== version;
  // Nothing saved yet: the defaults can be saved as they are, to create the first configuration.
  const firstSave = desired === null;
  const errors = useMemo(
    () => (dirty || firstSave ? validateDnsRuntime(runtimeOf(form, saved)) : []),
    [dirty, firstSave, form, saved],
  );
  const locked = editor.conflict || editor.busy;
  const change = (patch: Partial<RuntimeForm>) =>
    setDraft({ form: { ...form, ...patch }, basis: draft?.basis ?? version });
  const fields: Fields = {
    form,
    locked,
    change,
    err: (path) => (dirty ? errorAt(errors, `runtime.${path}`) : null),
  };
  const run = async (runtime: typeof saved) => {
    if (await editor.run([{ op: "set_runtime_settings", runtime }], version)) setDraft(null);
  };
  const editable = supported.cache_ttl_controls || supported.response_mode_controls;

  return (
    <SettingsSection
      title="Blocked answers and cache"
      action={
        editable && desired ? (
          <ResetMenu
            name="Blocked answers and cache"
            label="Reset to defaults"
            title="Reset cache and blocked answers?"
            confirmLabel="Reset"
            disabled={locked}
            onConfirm={() => {
              const { cache, deny } = defaultDnsRuntime();
              return run({ ...saved, cache, deny });
            }}
          />
        ) : null
      }
    >
      <RuntimeRows
        fields={fields}
        supported={supported}
        clearCache={<ClearCacheRow householdId={householdId} desired={desired} editor={editor} />}
      />
      {editable ? (
        <SettingsActionBar
          dirty={dirty}
          warning={moved ? DRAFT_OVERWRITES : undefined}
          onDiscard={() => setDraft(null)}
          onSave={() => void run(runtimeOf(form, saved))}
          saveDisabled={(!dirty && !firstSave) || errors.length > 0}
          busy={locked}
        />
      ) : null}
    </SettingsSection>
  );
}

/** Only what this gateway's DNS server can do. */
function RuntimeRows({
  fields,
  supported,
  clearCache,
}: {
  fields: Fields;
  supported: DnsSupportedView;
  clearCache: ReactNode;
}) {
  const { form, locked, change } = fields;
  return (
    <>
      {supported.response_mode_controls ? <BlockedAnswerRows {...fields} /> : null}
      {supported.dnssec ? (
        <SwitchRow
          label="Check DNSSEC signatures"
          disabled={locked}
          checked={form.dnssec}
          onChange={(dnssec) => change({ dnssec })}
        />
      ) : null}
      {supported.cache_ttl_controls ? (
        <SwitchRow
          label="Remember answers"
          disabled={locked}
          checked={form.cacheEnabled}
          onChange={(cacheEnabled) => change({ cacheEnabled })}
        />
      ) : null}
      {supported.cache_clear ? clearCache : null}
      {supported.cache_ttl_controls ? <CacheLimitRows {...fields} /> : null}
    </>
  );
}

function BlockedAnswerRows({ form, locked, err, change }: Fields) {
  const setMode = (mode: DenyMode) =>
    change(
      mode === "sinkhole" && form.ipv4.trim() === "" && form.ipv6.trim() === ""
        ? { mode, ipv4: "0.0.0.0" }
        : { mode },
    );
  return (
    <>
      <SettingRow label="When a site is blocked">
        <Choice
          label="When a site is blocked"
          className="md:w-56"
          value={form.mode}
          disabled={locked}
          onChange={setMode}
          options={DENY_OPTIONS}
        />
      </SettingRow>
      {form.mode === "sinkhole" ? (
        <>
          <SettingRow label="Address" error={err("deny") ?? err("deny.ipv4") ?? err("deny.ipv6")}>
            <div className="flex w-full gap-2">
              <Input
                aria-label="IPv4 address"
                aria-invalid={err("deny.ipv4") ? true : undefined}
                className="tabular-nums"
                placeholder="IPv4"
                value={form.ipv4}
                disabled={locked}
                onChange={(e) => change({ ipv4: e.target.value })}
              />
              <Input
                aria-label="IPv6 address"
                aria-invalid={err("deny.ipv6") ? true : undefined}
                className="tabular-nums"
                placeholder="IPv6"
                value={form.ipv6}
                disabled={locked}
                onChange={(e) => change({ ipv6: e.target.value })}
              />
            </div>
          </SettingRow>
          <SettingRow label="Devices remember it for">
            <NumberInput
              label="Seconds a blocked answer is remembered"
              unit="seconds"
              value={form.denyTtl}
              error={err("deny.ttl_secs")}
              disabled={locked}
              onChange={(denyTtl) => change({ denyTtl })}
            />
          </SettingRow>
        </>
      ) : null}
    </>
  );
}

function CacheLimitRows(fields: Fields) {
  const { form, locked, err, change } = fields;
  return (
    <MoreRows title="Cache limits">
      <SettingRow label="Most answers to keep">
        <NumberInput
          label="Most answers to keep"
          value={form.maxEntries}
          error={err("cache.max_entries")}
          disabled={locked}
          onChange={(maxEntries) => change({ maxEntries })}
        />
      </SettingRow>
      <TimeRangeRow
        {...fields}
        label="Keep answers for"
        path="positive"
        min={{ value: form.positiveMin, set: (positiveMin) => change({ positiveMin }) }}
        max={{ value: form.positiveMax, set: (positiveMax) => change({ positiveMax }) }}
      />
      <TimeRangeRow
        {...fields}
        label="Keep “not found” for"
        path="negative"
        min={{ value: form.negativeMin, set: (negativeMin) => change({ negativeMin }) }}
        max={{ value: form.negativeMax, set: (negativeMax) => change({ negativeMax }) }}
      />
    </MoreRows>
  );
}

interface Bound {
  value: string;
  set: (next: string) => void;
}

function TimeRangeRow({
  label,
  path,
  min,
  max,
  locked,
  err,
}: Fields & { label: string; path: "positive" | "negative"; min: Bound; max: Bound }) {
  const minError = err(`cache.${path}_min_ttl_secs`);
  const maxError = err(`cache.${path}_max_ttl_secs`);
  return (
    <SettingRow label={label} error={minError ?? maxError}>
      <div className="flex items-center gap-2">
        <NumberInput
          label={`${label}, shortest time in seconds`}
          placeholder="Default"
          unit="to"
          value={min.value}
          invalid={minError !== null}
          disabled={locked}
          onChange={min.set}
        />
        <NumberInput
          label={`${label}, longest time in seconds`}
          placeholder="Default"
          unit="seconds"
          value={max.value}
          invalid={maxError !== null}
          disabled={locked}
          onChange={max.set}
        />
      </div>
    </SettingRow>
  );
}

function ClearCacheRow({
  householdId,
  desired,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const clear = useClearDnsCache(householdId);
  const progress = useCacheClear(householdId);
  const version = editor.expectedVersion;
  return (
    <SettingRow label="Clear remembered answers">
      <div className="flex items-center justify-end gap-3">
        <span role="status" className="text-sm text-muted-foreground">
          <ClearCacheText progress={progress} />
        </span>
        <Button
          variant="outline"
          size="sm"
          disabled={!desired || editor.conflict || clear.isPending}
          onClick={() => void editor.exec((current) => clear.mutateAsync(current), version)}
        >
          Clear cache
        </Button>
      </div>
    </SettingRow>
  );
}

function ClearCacheText({ progress }: { progress: CacheClear }) {
  if (progress.state === "clearing") return <>Clearing…</>;
  if (progress.state === "cleared")
    return (
      <>
        Cleared <TimeAgo iso={progress.at} />
      </>
    );
  if (progress.state === "unconfirmed")
    return <span className="text-warning">The gateway didn’t confirm it</span>;
  return null;
}
