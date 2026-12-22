import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import type { DnsAccessSettings, DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import type { DnsEditor } from "./dnsEditor";
import { cleanLines } from "./dnsUpstreamForm";
import {
  GatewayOwnedCard,
  LinesRow,
  MoreRows,
  NumberInput,
  SettingRow,
  SwitchRow,
} from "./SettingRow";
import { DRAFT_STALE, ResetMenu, SettingsActionBar } from "./SettingsActionBar";

const initial = (): DnsAccessSettings => ({
  clients: { allowed_clients: [], blocked_clients: [] },
  rate_limit: { enabled: false, queries_per_second: 50, burst: 100 },
  limit_exemptions: [],
  refuse_any: false,
});
/** Digits only, so a half-typed number never becomes NaN. */
const digits = (raw: string) => Number(raw.replace(/\D/g, ""));

export function DnsAccessCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.access_settings;
  const version = editor.expectedVersion;
  const [draft, setDraft] = useState<{ value: DnsAccessSettings; basis: number } | null>(null);
  const value = draft?.value ?? saved ?? initial();
  const locked = editor.busy || editor.conflict;
  const moved = draft !== null && draft.basis !== version;
  const change = (patch: Partial<DnsAccessSettings>) =>
    setDraft({ value: { ...value, ...patch }, basis: draft?.basis ?? version });
  const limit = (patch: Partial<DnsAccessSettings["rate_limit"]>) =>
    change({ rate_limit: { ...value.rate_limit, ...patch } });
  const save = async () => {
    const settings = {
      ...value,
      clients: {
        allowed_clients: cleanLines(value.clients.allowed_clients),
        blocked_clients: cleanLines(value.clients.blocked_clients),
      },
      limit_exemptions: cleanLines(value.limit_exemptions),
    };
    if (await editor.run([{ op: "set_access", settings }], draft?.basis ?? version)) setDraft(null);
  };

  if (saved === undefined && draft === null)
    return (
      <GatewayOwnedCard
        title="Who can use DNS"
        action={
          <Button size="sm" variant="outline" disabled={locked} onClick={() => change({})}>
            Customise
          </Button>
        }
      />
    );
  return (
    <SettingsSection
      title="Who can use DNS"
      action={
        saved ? (
          <ResetMenu
            name="Who can use DNS"
            label="Use gateway settings"
            title="Use the gateway’s own access settings?"
            confirmLabel="Use gateway settings"
            disabled={locked}
            onConfirm={async () => {
              if (await editor.run([{ op: "reset_access" }], version)) setDraft(null);
            }}
          />
        ) : null
      }
    >
      <LinesRow
        label="Allowed devices"
        help="One IP address or network per line. Leave empty to allow everyone. Blocked devices are refused even when they are also allowed."
        placeholder={"Everyone, or\n192.168.1.0/24"}
        disabled={locked}
        value={value.clients.allowed_clients}
        onChange={(allowed_clients) => change({ clients: { ...value.clients, allowed_clients } })}
      />
      <LinesRow
        label="Blocked devices"
        placeholder="192.168.1.150"
        disabled={locked}
        value={value.clients.blocked_clients}
        onChange={(blocked_clients) => change({ clients: { ...value.clients, blocked_clients } })}
      />
      <SwitchRow
        label="Limit lookups per device"
        disabled={locked}
        checked={value.rate_limit.enabled}
        onChange={(enabled) => limit({ enabled })}
      />
      {value.rate_limit.enabled ? (
        <>
          <SettingRow label="Most lookups">
            <NumberInput
              label="Lookups per second"
              unit="a second"
              disabled={locked}
              value={String(value.rate_limit.queries_per_second)}
              onChange={(raw) => limit({ queries_per_second: digits(raw) })}
            />
          </SettingRow>
          <SettingRow label="Most in a short burst">
            <NumberInput
              label="Burst"
              unit="lookups"
              disabled={locked}
              value={String(value.rate_limit.burst)}
              onChange={(raw) => limit({ burst: digits(raw) })}
            />
          </SettingRow>
        </>
      ) : null}
      <MoreRows title="Advanced">
        <LinesRow
          label="Devices with no limit"
          placeholder="192.168.1.1"
          disabled={locked}
          value={value.limit_exemptions}
          onChange={(limit_exemptions) => change({ limit_exemptions })}
        />
        <SwitchRow
          label="Refuse ANY lookups"
          disabled={locked}
          checked={value.refuse_any}
          onChange={(refuse_any) => change({ refuse_any })}
        />
      </MoreRows>
      <SettingsActionBar
        dirty={draft !== null}
        busy={editor.busy}
        saveDisabled={locked || moved || draft === null}
        warning={moved ? DRAFT_STALE : undefined}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
      />
    </SettingsSection>
  );
}
