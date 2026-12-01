import { useState } from "react";
import { Network } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Textarea } from "@vantyr/ui/components/textarea";
import { validDnsClientNetwork } from "@/api/dnsManagementValidation";
import type { DnsAnswerSettings, DnsDesiredView } from "@/api/types";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { SettingRow } from "./SettingRow";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";
import type { DnsEditor } from "./dnsEditor";
export function DnsAnswersCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.answer_settings;
  const [draft, setDraft] = useState<{ basis: number; settings: DnsAnswerSettings } | null>(null);
  const form = draft?.settings ?? saved;
  const dirty = draft !== null && JSON.stringify(draft.settings) !== JSON.stringify(saved);
  const stale = draft !== null && draft.basis !== editor.expectedVersion;
  const locked = editor.conflict || editor.busy;
  const change = (patch: Partial<DnsAnswerSettings>) =>
    setDraft({ basis: draft?.basis ?? editor.expectedVersion, settings: { ...form!, ...patch } });
  const subnet = form?.edns_client_subnet;
  const valid =
    (!subnet || (subnet.includes("/") && validDnsClientNetwork(subnet))) &&
    form &&
    form.bogus_nxdomain_ips.length <= 64 &&
    form.bogus_nxdomain_ips.every(validDnsClientNetwork);
  return (
    <SettingsSection
      title="DNS answers"
      icon={<Network />}
      help="Control IPv6 answers, hosts-file lookups, and addresses that should never be returned. These settings apply after household and filter rules."
    >
      {form ? (
        <>
          <SettingRow
            label="Return IPv6 answers"
            description="Turning this off removes AAAA answers and IPv6 hints."
          >
            <Switch
              aria-label="Return IPv6 answers"
              disabled={locked}
              checked={!form.disable_ipv6}
              onCheckedChange={(enabled) => change({ disable_ipv6: !enabled })}
            />
          </SettingRow>
          <details className="px-5 py-4">
            <summary className="cursor-pointer text-sm font-medium">
              Advanced answer settings
            </summary>
            <div className="mt-4 space-y-4">
              <SettingRow
                label="Use gateway hosts file"
                description="Look up names in the gateway’s system hosts file."
              >
                <Switch
                  aria-label="Use gateway hosts file"
                  disabled={locked}
                  checked={form.use_hosts_file}
                  onCheckedChange={(use_hosts_file) => change({ use_hosts_file })}
                />
              </SettingRow>
              <label className="block space-y-2 text-sm">
                Custom EDNS client subnet
                <Input
                  aria-label="Custom EDNS client subnet"
                  placeholder="Optional, for example 203.0.113.0/24"
                  disabled={locked}
                  value={form.edns_client_subnet ?? ""}
                  onChange={(e) => change({ edns_client_subnet: e.target.value.trim() || null })}
                />
                <span className="block text-xs text-muted-foreground">
                  Optional. Sends this fixed subnet to default and domain-route DNS servers so they
                  can choose location-based answers. Leave blank to keep it private. Private
                  reverse-DNS lookups do not send it.
                </span>
              </label>
              <label className="block space-y-2 text-sm">
                Bogus-answer addresses
                <Textarea
                  aria-label="Bogus-answer addresses"
                  disabled={locked}
                  value={form.bogus_nxdomain_ips.join("\n")}
                  placeholder={"192.0.2.1\n2001:db8::/32"}
                  onChange={(e) =>
                    change({
                      bogus_nxdomain_ips: e.target.value
                        .split("\n")
                        .map((s) => s.trim())
                        .filter(Boolean),
                    })
                  }
                />
                <span className="block text-xs text-muted-foreground">
                  One IP address or network per line, up to 64. An answer containing a matching
                  address is replaced with “name does not exist”.
                </span>
              </label>
              {!valid ? (
                <p role="alert" className="text-sm text-destructive">
                  Check the subnet and bogus-answer addresses.
                </p>
              ) : null}
            </div>
          </details>
          <DnsAnswersActions
            dirty={dirty}
            editor={editor}
            saved={saved}
            stale={stale}
            setDraft={setDraft}
            form={form}
            draft={draft}
            locked={locked}
            valid={valid}
          />
        </>
      ) : (
        <div className="space-y-3 px-5 py-4">
          <p className="text-sm text-muted-foreground">
            Using the gateway’s existing answer settings.
          </p>
          <Button
            size="sm"
            variant="outline"
            disabled={locked}
            onClick={() =>
              setDraft({
                basis: editor.expectedVersion,
                settings: { disable_ipv6: false, use_hosts_file: false, bogus_nxdomain_ips: [] },
              })
            }
          >
            Customize answer settings
          </Button>
        </div>
      )}
    </SettingsSection>
  );
}

function DnsAnswersActions({
  dirty,
  editor,
  saved,
  stale,
  setDraft,
  form,
  draft,
  locked,
  valid,
}: {
  dirty: boolean;
  editor: DnsEditor;
  saved: DnsAnswerSettings | undefined;
  stale: boolean;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{ basis: number; settings: DnsAnswerSettings } | null>
  >;
  form: DnsAnswerSettings;
  draft: { basis: number; settings: DnsAnswerSettings } | null;
  locked: boolean;
  valid: boolean | undefined;
}) {
  return (
    <SettingsActionBar
      dirty={dirty}
      busy={editor.busy}
      note={saved ? "Custom answer settings saved" : "Proposed answer settings"}
      warning={stale ? "Settings changed elsewhere. Discard this draft and try again." : undefined}
      onDiscard={() => setDraft(null)}
      onSave={() => {
        void editor
          .run([{ op: "set_answers", settings: form }], draft?.basis ?? editor.expectedVersion)
          .then((ok) => {
            if (ok) setDraft(null);
          });
      }}
      saveDisabled={locked || !dirty || !valid || stale}
      secondary={
        saved ? (
          <ConfirmButton
            label="Restore gateway defaults"
            title="Restore answer settings?"
            body="Restore the gateway’s original IPv6, hosts-file and bogus-answer settings."
            confirmLabel="Restore defaults"
            disabled={locked}
            onConfirm={async () => {
              if (await editor.run([{ op: "reset_answers" }], editor.expectedVersion))
                setDraft(null);
            }}
          />
        ) : undefined
      }
    />
  );
}
