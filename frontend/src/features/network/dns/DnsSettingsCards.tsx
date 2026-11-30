import { useState } from "react";
import { Database, FileText, Filter, List, ShieldCheck, type LucideIcon } from "lucide-react";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import ScrubField from "@/components/react-bits/ScrubField";
import { Switch } from "@/components/common/SettingsSwitch";
import WakeSlider from "@/components/react-bits/WakeSlider";
import { matchText } from "@/features/devices/lib/format";
import { useDebouncedCommit } from "@/features/network/lib/useDebouncedCommit";
import type { DnsSupportedSettings, DnsView } from "@/features/network/runtime/types";
import { useDnsSettingsEdit } from "./dnsSettingsEdit";
import { SettingRow } from "./SettingRow";

type Ready<K extends keyof DnsView> = Extract<DnsView[K], { state: "ready" }>["data"];

const UNSUPPORTED_REASON: Record<keyof DnsSupportedSettings, string> = {
  serveExpired: "This server can’t serve expired answers yet.",
  rateLimit: "This server doesn’t apply a query rate limit yet.",
  retention: "This server doesn’t set query log retention yet.",
};

/** Stands in for a control the server doesn’t support, so a missing feature never looks adjustable. */
function NotAvailableYet() {
  return <span className="text-sm text-muted-foreground">Not available yet</span>;
}

const SCRUB = { accent: "var(--primary)", chipColor: "var(--muted)", label: "↔" } as const;

const PANEL_ICON: Record<string, LucideIcon> = {
  "Allow and block rules": Filter,
  "Other cache details": Database,
  Access: ShieldCheck,
  "Query log": FileText,
};

function Panel({ title, children }: { title: string; children: React.ReactNode }) {
  const Icon = PANEL_ICON[title] ?? List;
  return (
    <SettingsSection title={title} icon={<Icon />}>
      {children}
    </SettingsSection>
  );
}

export function FilteringCard({ filtering }: { filtering: Ready<"filtering"> }) {
  return (
    <Panel title="Allow and block rules">
      <SettingRow label="Always allowed">
        <span className="font-mono text-[0.8125rem]">
          {filtering.allow.length === 0 ? "None" : filtering.allow.map(matchText).join(", ")}
        </span>
      </SettingRow>
      <SettingRow label="Blocked by rule">
        <span className="font-mono text-[0.8125rem]">
          {filtering.block.length === 0 ? "None" : filtering.block.map(matchText).join(", ")}
        </span>
      </SettingRow>
    </Panel>
  );
}

/**
 * The cache details the server does not manage: serving expired answers and the live entry count. Cache
 * on/off, size, lifetimes and clearing are the real "Cache and blocked answers" settings.
 */
export function CacheCard({
  cache,
  supported,
}: {
  cache: Ready<"cache">;
  supported: DnsSupportedSettings;
}) {
  const edit = useDnsSettingsEdit();
  const version = edit.version;
  return (
    <Panel title="Other cache details">
      <SettingRow
        label="Serve expired answers while refreshing"
        description={supported.serveExpired ? undefined : UNSUPPORTED_REASON.serveExpired}
        help="Keeps names resolving through a short upstream outage, at the risk of briefly stale answers."
      >
        {supported.serveExpired ? (
          <Switch
            aria-label="Serve expired answers"
            disabled={edit.disabled}
            checked={cache.serveStale}
            onCheckedChange={(serveStale) => edit.commit({ cache: { serveStale } }, version)}
          />
        ) : (
          <NotAvailableYet />
        )}
      </SettingRow>
      <SettingRow label="Answers cached now">
        <span className="tabular-nums text-sm text-muted-foreground">
          {cache.entries.toLocaleString()}
        </span>
      </SettingRow>
    </Panel>
  );
}

export function AccessCard({
  access,
  supported,
}: {
  access: Ready<"access">;
  supported: DnsSupportedSettings;
}) {
  const edit = useDnsSettingsEdit();
  const version = edit.version;
  const shown = access.rateLimitPerSecond ?? 30;
  // A dragged value only holds until the saved setting or its version changes.
  const [draft, setDraft] = useState<{ key: string; value: number } | null>(null);
  const key = `${shown}:${version}`;
  const rate = draft && draft.key === key ? draft.value : shown;
  const setRate = (value: number) => setDraft({ key, value });
  // The commit carries the version the slider was dragged on, not the latest one when the timer fires.
  const save = useDebouncedCommit((change: { value: number; version: number }) =>
    edit.commit({ rateLimitPerSecond: change.value }, change.version),
  );
  return (
    <Panel title="Access">
      <SettingRow
        label="Queries per second, per device"
        description={supported.rateLimit ? undefined : UNSUPPORTED_REASON.rateLimit}
        help="A device asking faster than this is slowed down. It protects the server from a device stuck in a loop."
      >
        {supported.rateLimit ? (
          <WakeSlider
            ariaLabel="Queries per second per device"
            min={1}
            max={200}
            step={1}
            value={rate}
            disabled={edit.disabled}
            onChange={(value) => {
              setRate(value);
              save({ value, version });
            }}
            fillColor="var(--primary)"
            trackColor="var(--muted)"
            formatValue={(value) => `${Math.round(value)}/s`}
          />
        ) : (
          <NotAvailableYet />
        )}
      </SettingRow>
      <SettingRow
        label="Who may ask"
        help="Read-only. Editing the allowed address ranges is not available on this server yet."
      >
        <span className="font-mono text-[0.8125rem]">
          {access.allowedClients.length === 0 ? "None listed" : access.allowedClients.join(", ")}
        </span>
      </SettingRow>
    </Panel>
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
  const version = edit.version;
  return (
    <Panel title="Query log">
      <SettingRow
        label="Keep queries for"
        description={supported.retention ? undefined : UNSUPPORTED_REASON.retention}
        help="Older queries are deleted. The log records domains, not pages, and no request contents."
      >
        {supported.retention ? (
          <ScrubField
            {...SCRUB}
            suffix="days"
            min={1}
            max={30}
            step={1}
            disabled={edit.disabled}
            value={logging.retentionDays}
            onCommit={(retentionDays) => edit.commit({ retentionDays }, version)}
          />
        ) : (
          <NotAvailableYet />
        )}
      </SettingRow>
      <SettingRow label="Keep the device address">
        <span className="text-sm text-muted-foreground">
          {logging.keepClientAddress ? "Yes" : "No"}
        </span>
      </SettingRow>
    </Panel>
  );
}
