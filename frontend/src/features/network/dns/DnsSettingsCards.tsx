import { useState } from "react";
import { SectionCard } from "@/components/common/SectionCard";
import ScrubField from "@/components/react-bits/ScrubField";
import WakeSlider from "@/components/react-bits/WakeSlider";
import { useDebouncedCommit } from "@/features/network/lib/useDebouncedCommit";
import type { DnsSupportedSettings, DnsView } from "@/features/network/runtime/types";
import { FactRow } from "./DnsReadOnlyCards";
import { useDnsSettingsEdit } from "./dnsSettingsEdit";
import { SettingRow, SwitchRow } from "./SettingRow";

type Ready<K extends keyof DnsView> = Extract<DnsView[K], { state: "ready" }>["data"];

const SCRUB = { accent: "var(--primary)", chipColor: "var(--muted)", label: "↔" } as const;

export function CacheCard({
  cache,
  supported,
}: {
  cache: Ready<"cache">;
  supported: DnsSupportedSettings;
}) {
  const edit = useDnsSettingsEdit();
  return (
    <SectionCard rows title="Cache on the gateway">
      {supported.serveExpired ? (
        <SwitchRow
          label="Use old answers while refreshing"
          disabled={edit.disabled}
          checked={cache.serveStale}
          onChange={(serveStale) => edit.commit({ cache: { serveStale } }, edit.version)}
        />
      ) : null}
      <FactRow label="Remembered now">{cache.entries.toLocaleString()} answers</FactRow>
    </SectionCard>
  );
}

export function AccessCard({
  access,
  supported,
}: {
  access: Ready<"access">;
  supported: DnsSupportedSettings;
}) {
  if (!supported.rateLimit && access.allowedClients.length === 0) return null;
  return (
    <SectionCard rows title="Who can use the gateway">
      {access.allowedClients.length ? (
        <FactRow label="Allowed devices">{access.allowedClients.join(", ")}</FactRow>
      ) : null}
      {supported.rateLimit ? <RateLimitRow saved={access.rateLimitPerSecond ?? 30} /> : null}
    </SectionCard>
  );
}

function RateLimitRow({ saved }: { saved: number }) {
  const edit = useDnsSettingsEdit();
  const version = edit.version;
  // A dragged value only holds until the saved setting or its version changes.
  const [draft, setDraft] = useState<{ key: string; value: number } | null>(null);
  const key = `${saved}:${version}`;
  // The commit carries the version the slider was dragged on, not the latest one when the timer fires.
  const save = useDebouncedCommit((change: { value: number; version: number }) =>
    edit.commit({ rateLimitPerSecond: change.value }, change.version),
  );
  return (
    <SettingRow label="Lookups per second, per device">
      <WakeSlider
        ariaLabel="Lookups per second per device"
        min={1}
        max={200}
        step={1}
        value={draft?.key === key ? draft.value : saved}
        disabled={edit.disabled}
        onChange={(value) => {
          setDraft({ key, value });
          save({ value, version });
        }}
        fillColor="var(--primary)"
        trackColor="var(--muted)"
        formatValue={(value) => `${Math.round(value)}/s`}
      />
    </SettingRow>
  );
}

export function LoggingCard({
  logging,
  supported,
}: {
  logging: Ready<"logging">;
  supported: DnsSupportedSettings;
}) {
  const edit = useDnsSettingsEdit();
  return (
    <SectionCard rows title="Query log on the gateway">
      {supported.retention ? (
        <SettingRow label="Keep queries for">
          <ScrubField
            {...SCRUB}
            suffix="days"
            min={1}
            max={30}
            step={1}
            disabled={edit.disabled}
            value={logging.retentionDays}
            onCommit={(retentionDays) => edit.commit({ retentionDays }, edit.version)}
          />
        </SettingRow>
      ) : null}
      <FactRow label="Device addresses">{logging.keepClientAddress ? "Kept" : "Not kept"}</FactRow>
    </SectionCard>
  );
}
