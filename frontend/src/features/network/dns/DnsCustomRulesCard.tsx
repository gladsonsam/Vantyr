import { useState } from "react";
import { Textarea } from "@vantyr/ui/components/textarea";
import type { DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { DRAFT_STALE, ResetMenu, SettingsActionBar } from "./SettingsActionBar";
import type { DnsEditor } from "./dnsEditor";

export function DnsCustomRulesCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.custom_rules ?? "";
  const [draft, setDraft] = useState<{ rules: string; basis: number } | null>(null);
  const value = draft?.rules ?? saved;
  const dirty = draft !== null && value !== saved;
  const stale = draft !== null && draft.basis !== editor.expectedVersion;
  const tooLarge = new TextEncoder().encode(value).length > 8192 || value.split("\n").length > 256;
  const locked = editor.busy || editor.conflict;
  const save = async () => {
    if (
      await editor.run(
        [{ op: "set_custom_rules", rules: value }],
        draft?.basis ?? editor.expectedVersion,
      )
    )
      setDraft(null);
  };
  return (
    <SettingsSection
      title="Custom rules"
      help="Adblock rules for domains, one per line. Rules starting with @@ let a domain through your lists."
      action={
        saved ? (
          <ResetMenu
            name="Custom rules"
            label="Remove all"
            title="Remove all custom rules?"
            confirmLabel="Remove rules"
            disabled={locked}
            onConfirm={async () => {
              if (await editor.run([{ op: "reset_custom_rules" }], editor.expectedVersion))
                setDraft(null);
            }}
          />
        ) : null
      }
    >
      <div className="space-y-1.5 px-5 py-4">
        <Textarea
          aria-label="Custom rules, one per line"
          className="min-h-24 font-mono text-[0.8125rem]"
          value={value}
          disabled={locked}
          spellCheck={false}
          aria-invalid={tooLarge || undefined}
          onChange={(e) =>
            setDraft({ rules: e.target.value, basis: draft?.basis ?? editor.expectedVersion })
          }
          placeholder={"||ads.example^\n@@||allowed.example^"}
        />
        {tooLarge ? (
          <p role="alert" className="text-xs text-destructive">
            Keep this under 256 lines and 8 KB.
          </p>
        ) : null}
      </div>
      <SettingsActionBar
        dirty={dirty}
        warning={stale ? DRAFT_STALE : undefined}
        busy={editor.busy}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveDisabled={!dirty || locked || stale || tooLarge}
      />
    </SettingsSection>
  );
}
