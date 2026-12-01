import { useMemo, useState } from "react";
import { ShieldCheck } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { validateDnsSafeSearch } from "@/api/dnsManagementValidation";
import type { DnsDesiredView } from "@/api/types";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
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
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";

/**
 * The one managed global SafeSearch default. Narrow writes only: Save sends a single
 * `set_safe_search`, and Restore sends a single `reset_safe_search`, through the shared editor so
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
  const err = (key: string) => errorAt(errors, `safe_search.${key}`);
  const change = (patch: Partial<SafeSearchForm>) =>
    setDraft({
      form: { ...(form ?? newSafeSearchForm()), ...patch },
      basis: draft?.basis ?? version,
    });

  const save = async () => {
    if (!form) return;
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
      icon={<ShieldCheck />}
      help="This is a global default for gateways using the opt-in worker. Devices with their own safe-search settings keep theirs. Saving records what a gateway should do, not proof that it did it, and nothing here verifies enforcement. Older workers reject these fields, so upgrade the worker before relying on them."
    >
      {form === null ? (
        <SettingRow
          label="Global default"
          description="Not managed from here"
          help="The gateway keeps whatever it has configured locally. That value is not read or shown here, so an unmanaged slot is not the same as a saved off policy."
        >
          <div className="flex flex-wrap items-center justify-end gap-3">
            <span
              className="max-w-md text-right text-[0.8125rem] text-muted-foreground"
              role="status"
            >
              Safe search is not managed from here. Choosing to manage it saves a new global
              default; devices with their own settings still use theirs.
            </span>
            <Button
              size="sm"
              disabled={locked}
              onClick={() => setDraft({ form: newSafeSearchForm(), basis: version })}
            >
              Set a global default
            </Button>
          </div>
        </SettingRow>
      ) : (
        <>
          {!managed ? (
            <SettingRow label="New global default">
              <p className="text-right text-[0.8125rem] text-muted-foreground">
                These are proposed values to save, not a reading of the gateway’s local setting.
                {desired === null
                  ? " Saving creates the first configuration with this policy."
                  : ""}
              </p>
            </SettingRow>
          ) : null}
          <SettingRow
            label="Manage safe search"
            help="Turning this off keeps the provider choices below. It does not restore the gateway’s local setting; use Restore gateway local setting for that. An explicit off is still a managed policy."
          >
            <Switch
              aria-label="Manage safe search"
              disabled={locked}
              checked={form.enabled}
              onCheckedChange={(enabled) => change({ enabled })}
            />
          </SettingRow>
          <SafeSearchProviderControls
            form={form}
            locked={locked}
            change={change}
            googleHelp="The global default asks the gateway to return safe-search results for Google. These switches stay set while the policy is off; changing them always needs Save."
            bingHelp="The global default asks the gateway to return safe-search results for Bing. These switches stay set while the policy is off; changing them always needs Save."
            youtubeHelp="The global default asks the gateway to use this YouTube Restricted Mode. Device overrides remain authoritative."
          />
          {err("enabled") || err("google") || err("bing") || err("youtube") ? (
            <p role="alert" className="px-5 py-3 text-right text-xs text-destructive">
              {err("enabled") ?? err("google") ?? err("bing") ?? err("youtube")}
            </p>
          ) : null}
          <SafeSearchActions
            dirty={dirty}
            moved={moved}
            version={version}
            draftBasis={draft?.basis}
            managed={managed}
            setDraft={setDraft}
            save={save}
            errors={errors}
            locked={locked}
            desired={desired}
            reset={reset}
          />
        </>
      )}
    </SettingsSection>
  );
}

function SafeSearchActions({
  dirty,
  moved,
  version,
  draftBasis,
  managed,
  setDraft,
  save,
  errors,
  locked,
  desired,
  reset,
}: {
  dirty: boolean;
  moved: boolean;
  version: number;
  draftBasis: number | undefined;
  managed: boolean;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{ form: SafeSearchForm; basis: number } | null>
  >;
  save: () => Promise<void>;
  errors: import("@/api/dnsManagementValidation").DnsFieldError[];
  locked: boolean;
  desired: DnsDesiredView | null;
  reset: () => Promise<void>;
}) {
  return (
    <SettingsActionBar
      dirty={dirty}
      warning={
        moved
          ? `The saved settings changed to v${version} after you started editing (from v${draftBasis}). Your edits are kept; saving replaces the managed global default.`
          : undefined
      }
      note={
        managed
          ? "Managed. Saving records what the gateway should do, not that it did."
          : "Not managed: gateways use their own local setting."
      }
      onDiscard={() => setDraft(null)}
      onSave={() => void save()}
      saveLabel={moved ? `Save over v${version}` : managed ? "Save" : "Save global default"}
      saveDisabled={(!dirty && managed) || errors.length > 0}
      busy={locked}
      secondary={
        managed && desired ? (
          <ConfirmButton
            label="Use gateway setting"
            title="Stop managing SafeSearch?"
            confirmLabel="Restore"
            disabled={locked}
            body="Removes only this managed global default, so gateways use their own local SafeSearch setting. Cache, blocked answers, lists, services and all managed device policies stay as they are."
            onConfirm={() => reset()}
          />
        ) : null
      }
    />
  );
}

function hasSafeSearchChanges(
  saved: import("@/api/types").DnsSafeSearchSettings | undefined,
  draft: { form: SafeSearchForm; basis: number } | null,
) {
  return (
    draft !== null &&
    (saved === undefined || !sameSafeSearchForm(draft.form, formOfSafeSearch(saved)))
  );
}
