import { useState } from "react";
import { ListFilter } from "lucide-react";
import { Textarea } from "@vantyr/ui/components/textarea";
import type { DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";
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
      title="Custom filtering rules"
      icon={<ListFilter />}
      help="Add your own blocking rules and exceptions. Exceptions affect filter lists; household access rules still apply."
    >
      <div className="space-y-3 px-5 py-4">
        <label htmlFor="dns-custom-rules" className="text-sm">
          One rule per line
        </label>
        <Textarea
          id="dns-custom-rules"
          className="min-h-44 font-mono text-sm"
          value={value}
          disabled={locked}
          onChange={(e) =>
            setDraft({ rules: e.target.value, basis: draft?.basis ?? editor.expectedVersion })
          }
          placeholder={
            "! Block a domain and its subdomains\n||ads.example^\n! Allow a domain through filter lists\n@@||allowed.example^"
          }
        />
        <p className="text-xs text-muted-foreground">
          Supports domain rules, exceptions, hostname regular expressions and supported $dnsrewrite
          rules. Up to 256 lines and 8 KB. Invalid rules leave your saved settings unchanged.
        </p>
        {tooLarge ? (
          <p role="alert" className="text-sm text-destructive">
            Reduce this to 256 lines and 8 KB.
          </p>
        ) : null}
      </div>
      <SettingsActionBar
        dirty={dirty}
        note={saved ? "Custom rules saved" : "No custom rules"}
        warning={
          stale ? "Settings changed elsewhere. Discard this draft and try again." : undefined
        }
        busy={editor.busy}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveDisabled={!dirty || locked || stale || tooLarge}
        secondary={
          saved ? (
            <ConfirmButton
              label="Remove custom rules"
              title="Remove all custom rules?"
              body="Your filter lists and household access rules stay active."
              confirmLabel="Remove rules"
              disabled={locked}
              onConfirm={async () => {
                if (await editor.run([{ op: "reset_custom_rules" }], editor.expectedVersion))
                  setDraft(null);
              }}
            />
          ) : undefined
        }
      />
    </SettingsSection>
  );
}
