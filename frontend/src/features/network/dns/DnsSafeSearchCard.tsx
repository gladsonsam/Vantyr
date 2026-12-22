import { useMemo, useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { validateDnsSafeSearch } from "@/api/dnsManagementValidation";
import type { DnsDesiredView, DnsSafeSearchSettings } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import type { DnsEditor } from "./dnsEditor";
import {
  formOfSafeSearch,
  newSafeSearchForm,
  safeSearchOf,
  sameSafeSearchForm,
  type SafeSearchForm,
} from "./dnsSafeSearchForm";
import { SafeSearchProviderControls } from "./SafeSearchProviderControls";
import { GatewayOwnedCard, SwitchRow } from "./SettingRow";
import { DRAFT_OVERWRITES, ResetMenu, SettingsActionBar } from "./SettingsActionBar";

/**
 * The one managed global SafeSearch default. Narrow writes only: Save sends a single
 * `set_safe_search`, and giving it up sends a single `reset_safe_search`, through the shared editor so
 * the PATCH route, grant, CSRF and version check stay the same as every other DNS write.
 */
export function DnsSafeSearchCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.safe_search;
  const managed = saved !== undefined;
  const version = editor.expectedVersion;
  const [draft, setDraft] = useState<{ form: SafeSearchForm; basis: number } | null>(null);
  const form = draft?.form ?? (managed ? formOfSafeSearch(saved) : null);
  const dirty = hasSafeSearchChanges(saved, draft);
  const moved = dirty && draft?.basis !== version;
  const locked = editor.conflict || editor.busy;
  const errors = useMemo(
    () => (form ? validateDnsSafeSearch(safeSearchOf(form), "safe_search") : []),
    [form],
  );

  if (form === null)
    return (
      <GatewayOwnedCard
        title="Safe search"
        action={
          <Button
            size="sm"
            variant="outline"
            disabled={locked}
            onClick={() => setDraft({ form: newSafeSearchForm(), basis: version })}
          >
            Customise
          </Button>
        }
      />
    );

  const change = (patch: Partial<SafeSearchForm>) =>
    setDraft({ form: { ...form, ...patch }, basis: draft?.basis ?? version });
  const save = async () => {
    const ok = await editor.run(
      [{ op: "set_safe_search", safe_search: safeSearchOf(form) }],
      version,
    );
    if (ok) setDraft(null);
  };
  const reset = async () => {
    const ok = await editor.run([{ op: "reset_safe_search" }], version);
    if (ok) setDraft(null);
  };

  return (
    <SettingsSection
      title="Safe search"
      action={
        managed ? (
          <ResetMenu
            name="Safe search"
            label="Use gateway settings"
            title="Use the gateway’s own safe search settings?"
            confirmLabel="Use gateway settings"
            disabled={locked}
            onConfirm={reset}
          />
        ) : null
      }
    >
      <SwitchRow
        label="Filter search results"
        disabled={locked}
        checked={form.enabled}
        onChange={(enabled) => change({ enabled })}
      />
      {form.enabled ? (
        <SafeSearchProviderControls form={form} locked={locked} change={change} />
      ) : null}
      {errors[0] ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {errors[0].message}
        </p>
      ) : null}
      <SettingsActionBar
        dirty={dirty}
        warning={moved ? DRAFT_OVERWRITES : undefined}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveDisabled={!dirty || errors.length > 0}
        busy={locked}
      />
    </SettingsSection>
  );
}

function hasSafeSearchChanges(
  saved: DnsSafeSearchSettings | undefined,
  draft: { form: SafeSearchForm; basis: number } | null,
) {
  return (
    draft !== null &&
    (saved === undefined || !sameSafeSearchForm(draft.form, formOfSafeSearch(saved)))
  );
}
