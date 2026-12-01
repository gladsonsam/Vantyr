import { useMemo, useState } from "react";
import { Database } from "lucide-react";
import { Input } from "@vantyr/ui/components/input";
import { defaultDnsRuntime, validateDnsRuntime } from "@/api/dnsManagementValidation";
import { isDnsCacheClearRequestLive } from "@/api/dnsCacheClear";
import { useClearDnsCache, useDnsCacheClearRequest } from "@/api/queries/dnsManagement";
import type { DnsCacheClearResult, DnsDesiredView, DnsSupportedView } from "@/api/types";
import { OptionCards } from "@/features/network/components/OptionCards";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { HoldAction } from "@/features/network/gateways/HoldAction";
import { useRerenderAt } from "@/features/network/lib/useRerenderAt";
import { errorAt, type DnsEditor } from "./dnsEditor";
import { formOf, runtimeOf, sameForm, type DenyMode, type RuntimeForm } from "./dnsRuntimeForm";
import { SettingRow } from "./SettingRow";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";

const DENY_OPTIONS = [
  {
    value: "nxdomain",
    title: "Say the site doesn’t exist",
    description: "The page simply won’t load. The usual choice.",
  },
  {
    value: "refused",
    title: "Refuse to answer",
    description: "The device is told the request was declined. Some apps keep retrying.",
  },
  {
    value: "sinkhole",
    title: "Send it to a dead end",
    description: "The device gets an address you choose, such as 0.0.0.0, so nothing loads.",
  },
] as const;

const NOT_SUPPORTED = <span className="text-sm text-muted-foreground">Not available yet</span>;

function NumberField({
  label,
  value,
  placeholder,
  error,
  disabled,
  onChange,
}: {
  label: string;
  value: string;
  placeholder?: string;
  error: string | null;
  disabled: boolean;
  onChange: (next: string) => void;
}) {
  return (
    <div className="space-y-1">
      <Input
        aria-label={label}
        aria-invalid={error ? true : undefined}
        inputMode="numeric"
        className="h-8 w-28 text-right tabular-nums"
        value={value}
        placeholder={placeholder}
        disabled={disabled}
        onChange={(e) => onChange(e.target.value)}
      />
      {error ? (
        <p role="alert" className="max-w-56 text-right text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}

/** What the last POST returned, worded for what it proves: a queued (or reused) token, never a clear. */
function RequestNote({
  requested,
  savedVersion,
}: {
  requested: DnsCacheClearResult;
  savedVersion: number;
}) {
  const target = `request ${requested.clear_seq}, settings v${requested.config_version}${
    requested.config_version !== savedVersion ? `, not the saved v${savedVersion}` : ""
  }`;
  if (!isDnsCacheClearRequestLive(requested)) {
    return (
      <>
        The last request ({target}) expired <TimeAgo iso={requested.expires_at} />. If a gateway
        acknowledged it, the status below says so; otherwise it was not confirmed.
      </>
    );
  }
  return requested.created ? (
    <>
      Queued as {target}, valid until <TimeAgo iso={requested.expires_at} />. Not confirmed until a
      gateway acknowledges it below.
    </>
  ) : (
    <>
      An existing request was reused ({target}); no new request was made, because one was made in
      the last {requested.cooldown_secs} seconds. It may already have been acknowledged: see each
      gateway below. Valid until <TimeAgo iso={requested.expires_at} />.
    </>
  );
}

function CacheClearRow({
  householdId,
  desired,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const clear = useClearDnsCache(householdId);
  // The server's token for this household, kept in the query cache (see useDnsCacheClearRequest).
  const requested = useDnsCacheClearRequest(householdId);
  useRerenderAt([requested?.expires_at]);
  const version = editor.expectedVersion;
  const disabled = !desired || editor.conflict || clear.isPending;
  return (
    <SettingRow
      label="Clear cache"
      description={
        desired
          ? undefined
          : "Save a DNS configuration first. There is nothing for a gateway to clear against yet."
      }
      help="Queues a command for the DNS gateways to drop their cached answers. It does not change the settings, does not prove any cache was cleared, and does not say how many answers were removed. The gateway status below shows each step as the gateway reports it. One request per minute."
    >
      <div className="flex flex-wrap items-center justify-end gap-3">
        <span className="max-w-md text-right text-[0.8125rem] text-muted-foreground" role="status">
          {requested ? (
            <RequestNote requested={requested} savedVersion={version} />
          ) : (
            "Hold to queue a clear. It is not confirmed until a gateway acknowledges it."
          )}
        </span>
        <HoldAction
          ariaLabel="Clear cache"
          doneLabel="Queued"
          destructive={false}
          disabled={disabled}
          onHold={() => void editor.exec((current) => clear.mutateAsync(current), version)}
        >
          Clear cache
        </HoldAction>
      </div>
    </SettingRow>
  );
}

/**
 * The server-managed cache and blocked-answer settings. They are saved as one whole runtime object
 * against the config version loaded here, and a saved setting is only what the gateway should do, not
 * proof that it does. An unsaved draft survives a stale-version reload; saving it afterwards is a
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
  const err = (path: string) => (dirty ? errorAt(errors, `runtime.${path}`) : null);
  const mode = (next: DenyMode) =>
    change(
      next === "sinkhole" && form.ipv4.trim() === "" && form.ipv6.trim() === ""
        ? { mode: next, ipv4: "0.0.0.0" }
        : { mode: next },
    );

  const save = async () => {
    const ok = await editor.run(
      [{ op: "set_runtime_settings", runtime: runtimeOf(form, saved) }],
      version,
    );
    if (ok) setDraft(null);
  };
  const reset = async () => {
    const defaults = defaultDnsRuntime();
    const ok = await editor.run(
      [
        {
          op: "set_runtime_settings",
          runtime: { ...saved, cache: defaults.cache, deny: defaults.deny },
        },
      ],
      version,
    );
    if (ok) setDraft(null);
  };

  return (
    <SettingsSection
      title="Cache and blocked answers"
      icon={<Database />}
      help="Remember answers to reduce repeat lookups and choose what devices receive when a name is blocked. Saved changes take effect when your gateway applies them."
    >
      {supported.cache_ttl_controls ? (
        <>
          <SettingRow
            label="Cache answers"
            help="Remembering answers makes repeat lookups faster and sends fewer questions upstream."
          >
            <Switch
              aria-label="Cache answers"
              disabled={locked}
              checked={form.cacheEnabled}
              onCheckedChange={(cacheEnabled) => change({ cacheEnabled })}
            />
          </SettingRow>
          <details className="px-5 py-4">
            <summary className="cursor-pointer text-sm font-medium">
              Advanced cache settings
            </summary>
            <SettingRow
              label="Most answers to keep"
              help="A limit on the number of cached responses, not on memory. 0 turns the cache off. It is not how many answers are cached right now, which is not reported."
            >
              <NumberField
                label="Most answers to keep"
                value={form.maxEntries}
                error={err("cache.max_entries")}
                disabled={locked}
                onChange={(maxEntries) => change({ maxEntries })}
              />
            </SettingRow>
            <SettingRow
              label="Keep found answers for"
              description="Seconds, between the shortest and longest. Empty uses the gateway’s own default."
            >
              <div className="flex items-start gap-2">
                <NumberField
                  label="Shortest time to keep a found answer, seconds"
                  placeholder="Default"
                  value={form.positiveMin}
                  error={err("cache.positive_min_ttl_secs")}
                  disabled={locked}
                  onChange={(positiveMin) => change({ positiveMin })}
                />
                <span className="pt-1.5 text-sm text-muted-foreground">to</span>
                <NumberField
                  label="Longest time to keep a found answer, seconds"
                  placeholder="Default"
                  value={form.positiveMax}
                  error={err("cache.positive_max_ttl_secs")}
                  disabled={locked}
                  onChange={(positiveMax) => change({ positiveMax })}
                />
              </div>
            </SettingRow>
            <SettingRow
              label="Keep “no such name” answers for"
              description="Seconds, between the shortest and longest. Empty uses the gateway’s own default."
            >
              <div className="flex items-start gap-2">
                <NumberField
                  label="Shortest time to keep a no-such-name answer, seconds"
                  placeholder="Default"
                  value={form.negativeMin}
                  error={err("cache.negative_min_ttl_secs")}
                  disabled={locked}
                  onChange={(negativeMin) => change({ negativeMin })}
                />
                <span className="pt-1.5 text-sm text-muted-foreground">to</span>
                <NumberField
                  label="Longest time to keep a no-such-name answer, seconds"
                  placeholder="Default"
                  value={form.negativeMax}
                  error={err("cache.negative_max_ttl_secs")}
                  disabled={locked}
                  onChange={(negativeMax) => change({ negativeMax })}
                />
              </div>
            </SettingRow>
          </details>
        </>
      ) : (
        <SettingRow
          label="Cache settings"
          description="This server does not manage cache settings."
        >
          {NOT_SUPPORTED}
        </SettingRow>
      )}
      {supported.dnssec ? (
        <SettingRow
          label="Validate DNSSEC"
          description="Check signed DNS answers. Invalid signatures return an error instead of an answer."
        >
          <Switch
            aria-label="Validate DNSSEC"
            disabled={locked}
            checked={form.dnssec}
            onCheckedChange={(dnssec) => change({ dnssec })}
          />
        </SettingRow>
      ) : null}
      {supported.response_mode_controls ? (
        <>
          <div className="space-y-3 px-5 py-4">
            <div>
              <p className="text-sm font-medium">When a site is blocked</p>
              <p className="text-[0.8125rem] text-muted-foreground">
                What a device is told when it asks for a name you block.
              </p>
            </div>
            <OptionCards
              label="When a site is blocked"
              value={form.mode}
              disabled={locked}
              onChange={mode}
              options={DENY_OPTIONS}
            />
          </div>
          {form.mode === "sinkhole" ? (
            <>
              <SinkholeAddressFields err={err} form={form} locked={locked} change={change} />
              <SettingRow
                label="Blocked answer lifetime"
                description="Seconds a blocked answer may be remembered."
              >
                <NumberField
                  label="Blocked answer lifetime, seconds"
                  value={form.denyTtl}
                  error={err("deny.ttl_secs")}
                  disabled={locked}
                  onChange={(denyTtl) => change({ denyTtl })}
                />
              </SettingRow>
            </>
          ) : null}
        </>
      ) : (
        <SettingRow
          label="Blocked answer"
          description="This server does not manage the blocked response."
        >
          {NOT_SUPPORTED}
        </SettingRow>
      )}
      {supported.cache_clear ? (
        <CacheClearRow householdId={householdId} desired={desired} editor={editor} />
      ) : (
        <SettingRow label="Clear cache" description="This server cannot queue a cache clear.">
          {NOT_SUPPORTED}
        </SettingRow>
      )}
      {supported.cache_ttl_controls || supported.response_mode_controls ? (
        <DnsRuntimeActions
          dirty={dirty}
          moved={moved}
          version={version}
          draftBasis={draft?.basis}
          desired={desired}
          setDraft={setDraft}
          save={save}
          firstSave={firstSave}
          errors={errors}
          locked={locked}
          reset={reset}
        />
      ) : null}
    </SettingsSection>
  );
}

function SinkholeAddressFields({
  err,
  form,
  locked,
  change,
}: {
  err: (path: string) => string | null;
  form: RuntimeForm;
  locked: boolean;
  change: (patch: Partial<RuntimeForm>) => void;
}) {
  return (
    <SettingRow
      label="Sinkhole addresses"
      description="At least one. An IPv4 address answers A questions and an IPv6 address answers AAAA."
    >
      <div className="flex flex-wrap items-start justify-end gap-2">
        <div className="space-y-1">
          <Input
            aria-label="Sinkhole IPv4 address"
            aria-invalid={err("deny.ipv4") ? true : undefined}
            className="h-8 w-40 font-mono text-[0.8125rem]"
            placeholder="IPv4, e.g. 0.0.0.0"
            value={form.ipv4}
            disabled={locked}
            onChange={(e) => change({ ipv4: e.target.value })}
          />
          {err("deny.ipv4") ? (
            <p role="alert" className="max-w-48 text-xs text-destructive">
              {err("deny.ipv4")}
            </p>
          ) : null}
        </div>
        <div className="space-y-1">
          <Input
            aria-label="Sinkhole IPv6 address"
            aria-invalid={err("deny.ipv6") ? true : undefined}
            className="h-8 w-48 font-mono text-[0.8125rem]"
            placeholder="IPv6, e.g. ::"
            value={form.ipv6}
            disabled={locked}
            onChange={(e) => change({ ipv6: e.target.value })}
          />
          {err("deny.ipv6") ? (
            <p role="alert" className="max-w-48 text-xs text-destructive">
              {err("deny.ipv6")}
            </p>
          ) : null}
        </div>
      </div>
      {err("deny") ? (
        <p role="alert" className="text-right text-xs text-destructive">
          {err("deny")}
        </p>
      ) : null}
    </SettingRow>
  );
}

function DnsRuntimeActions({
  dirty,
  moved,
  version,
  draftBasis,
  desired,
  setDraft,
  save,
  firstSave,
  errors,
  locked,
  reset,
}: {
  dirty: boolean;
  moved: boolean;
  version: number;
  draftBasis: number | undefined;
  desired: DnsDesiredView | null;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{ form: RuntimeForm; basis: number } | null>
  >;
  save: () => Promise<void>;
  firstSave: boolean;
  errors: import("@/api/dnsManagementValidation").DnsFieldError[];
  locked: boolean;
  reset: () => Promise<void>;
}) {
  return (
    <SettingsActionBar
      dirty={dirty}
      warning={
        moved
          ? `The saved settings changed to v${version} after you started editing (from v${draftBasis}). Your edits are kept; saving replaces the saved cache and blocked-answer settings.`
          : undefined
      }
      note={
        desired
          ? `Saved as version ${desired.config_version}.`
          : "Nothing is saved yet. Saving creates the first configuration."
      }
      onDiscard={() => setDraft(null)}
      onSave={() => void save()}
      saveLabel={moved ? `Save over v${version}` : "Save"}
      saveDisabled={(!dirty && !firstSave) || errors.length > 0}
      busy={locked}
      secondary={
        desired ? (
          <ConfirmButton
            label="Reset to defaults"
            title="Reset cache and blocked answers?"
            confirmLabel="Reset"
            disabled={locked}
            body="Restore the cache and blocked-answer defaults. DNS servers, devices, filtering rules and SafeSearch settings are preserved."
            onConfirm={() => reset()}
          />
        ) : null
      }
    />
  );
}
