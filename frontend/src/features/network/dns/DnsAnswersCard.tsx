import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { validDnsClientNetwork } from "@/api/dnsManagementValidation";
import type { DnsAnswerSettings, DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { cleanLines } from "./dnsUpstreamForm";
import { GatewayOwnedCard, LinesRow, MoreRows, SettingRow, SwitchRow } from "./SettingRow";
import { DRAFT_STALE, ResetMenu, SettingsActionBar } from "./SettingsActionBar";
import type { DnsEditor } from "./dnsEditor";

const initial = (): DnsAnswerSettings => ({
  disable_ipv6: false,
  use_hosts_file: false,
  bogus_nxdomain_ips: [],
});

const validSubnet = (subnet: string | null | undefined) =>
  !subnet || (subnet.includes("/") && validDnsClientNetwork(subnet));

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
  const change = (settings: DnsAnswerSettings) =>
    setDraft({ basis: draft?.basis ?? editor.expectedVersion, settings });

  if (!form)
    return (
      <GatewayOwnedCard
        title="Answers"
        action={
          <Button size="sm" variant="outline" disabled={locked} onClick={() => change(initial())}>
            Customise
          </Button>
        }
      />
    );

  const subnetOk = validSubnet(form.edns_client_subnet);
  const ignored = cleanLines(form.bogus_nxdomain_ips);
  const ignoredOk = ignored.length <= 64 && ignored.every(validDnsClientNetwork);
  const save = async () => {
    const basis = draft?.basis ?? editor.expectedVersion;
    const settings = { ...form, bogus_nxdomain_ips: ignored };
    if (await editor.run([{ op: "set_answers", settings }], basis)) setDraft(null);
  };
  return (
    <SettingsSection
      title="Answers"
      action={
        saved ? (
          <ResetMenu
            name="Answers"
            label="Use gateway settings"
            title="Use the gateway’s own answer settings?"
            confirmLabel="Use gateway settings"
            disabled={locked}
            onConfirm={async () => {
              if (await editor.run([{ op: "reset_answers" }], editor.expectedVersion))
                setDraft(null);
            }}
          />
        ) : null
      }
    >
      <AnswerRows
        form={form}
        locked={locked}
        subnetOk={subnetOk}
        ignoredOk={ignoredOk}
        change={change}
      />
      <SettingsActionBar
        dirty={dirty}
        busy={editor.busy}
        warning={stale ? DRAFT_STALE : undefined}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveDisabled={locked || !dirty || !subnetOk || !ignoredOk || stale}
      />
    </SettingsSection>
  );
}

function AnswerRows({
  form,
  locked,
  subnetOk,
  ignoredOk,
  change,
}: {
  form: DnsAnswerSettings;
  locked: boolean;
  subnetOk: boolean;
  ignoredOk: boolean;
  change: (settings: DnsAnswerSettings) => void;
}) {
  return (
    <>
      <SwitchRow
        label="Return IPv6 addresses"
        disabled={locked}
        checked={!form.disable_ipv6}
        onChange={(enabled) => change({ ...form, disable_ipv6: !enabled })}
      />
      <MoreRows title="Advanced">
        <SwitchRow
          label="Use the gateway’s hosts file"
          disabled={locked}
          checked={form.use_hosts_file}
          onChange={(use_hosts_file) => change({ ...form, use_hosts_file })}
        />
        <SettingRow
          label="Client subnet"
          help="Sent to your DNS servers so they can pick answers near you. Leave empty to keep it private."
          error={subnetOk ? null : "Enter a network such as 203.0.113.0/24."}
        >
          <Input
            aria-label="Client subnet"
            aria-invalid={subnetOk ? undefined : true}
            placeholder="203.0.113.0/24"
            disabled={locked}
            value={form.edns_client_subnet ?? ""}
            onChange={(e) => change({ ...form, edns_client_subnet: e.target.value.trim() || null })}
          />
        </SettingRow>
        <LinesRow
          label="Addresses to treat as “not found”"
          placeholder={"192.0.2.1\n2001:db8::/32"}
          disabled={locked}
          value={form.bogus_nxdomain_ips}
          error={ignoredOk ? null : "Enter up to 64 IP addresses or networks, one per line."}
          onChange={(bogus_nxdomain_ips) => change({ ...form, bogus_nxdomain_ips })}
        />
      </MoreRows>
    </>
  );
}
