import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, errorText } from "@/api";
import type { DnsPrivacyView } from "@/api/types";
import { RetryButton } from "@/components/common/ActionNotice";
import { SectionEmpty } from "@/components/common/SectionCard";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { NumberInput, SettingRow } from "./SettingRow";
import { DRAFT_STALE, SettingsActionBar } from "./SettingsActionBar";

interface Draft {
  days: string;
  count: string;
  basis: number;
}

const inRange = (raw: string, max: number) =>
  /^\d+$/.test(raw) && Number(raw) >= 1 && Number(raw) <= max;

export function DnsPrivacyCard({ householdId }: { householdId: string }) {
  const queryKey = ["network", householdId, "dns-privacy"];
  const settings = useQuery({ queryKey, queryFn: () => api.dnsPrivacy(householdId) });
  if (settings.data)
    return <Retention householdId={householdId} saved={settings.data} settings={settings} />;
  return (
    <SettingsSection
      title="Query log"
      action={settings.isError ? <RetryButton onClick={() => void settings.refetch()} /> : null}
    >
      <SectionEmpty>{settings.isError ? "Couldn’t load this setting" : "Loading…"}</SectionEmpty>
    </SettingsSection>
  );
}

function Retention({
  householdId,
  saved,
  settings,
}: {
  householdId: string;
  saved: DnsPrivacyView;
  settings: { refetch: () => Promise<unknown> };
}) {
  const cache = useQueryClient();
  const [draft, setDraft] = useState<Draft | null>(null);
  const form = draft ?? {
    days: String(saved.keep_days),
    count: String(saved.max_queries),
    basis: saved.version,
  };
  const dirty = form.days !== String(saved.keep_days) || form.count !== String(saved.max_queries);
  const daysOk = inRange(form.days, saved.max_keep_days);
  const countOk = inRange(form.count, saved.max_query_limit);
  const stale = form.basis !== saved.version;
  const shorter = Number(form.days) < saved.keep_days || Number(form.count) < saved.max_queries;
  const mutation = useMutation({
    mutationFn: () =>
      api.dnsPrivacySave(householdId, {
        expected_version: form.basis,
        keep_days: Number(form.days),
        max_queries: Number(form.count),
      }),
    onSuccess: async (value) => {
      cache.setQueryData(["network", householdId, "dns-privacy"], value);
      setDraft(null);
      await cache.invalidateQueries({ queryKey: ["network", householdId] });
    },
  });
  const deletes = dirty && shorter ? "Saving deletes older queries right away." : undefined;
  return (
    <SettingsSection title="Query log">
      <SettingRow label="Keep queries for">
        <NumberInput
          label="Days to keep queries"
          unit="days"
          value={form.days}
          disabled={mutation.isPending}
          error={daysOk ? null : `Enter 1 to ${saved.max_keep_days} days.`}
          onChange={(days) => setDraft({ ...form, days })}
        />
      </SettingRow>
      <SettingRow label="Keep at most">
        <NumberInput
          label="Most queries to keep"
          unit="queries"
          value={form.count}
          disabled={mutation.isPending}
          error={countOk ? null : `Enter 1 to ${saved.max_query_limit.toLocaleString()} queries.`}
          onChange={(count) => setDraft({ ...form, count })}
        />
      </SettingRow>
      {mutation.isError ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {errorText(mutation.error)}
        </p>
      ) : null}
      <SettingsActionBar
        dirty={dirty}
        warning={stale ? DRAFT_STALE : deletes}
        busy={mutation.isPending}
        onDiscard={() => {
          setDraft(null);
          void settings.refetch();
        }}
        onSave={() => mutation.mutate()}
        saveDisabled={!dirty || !daysOk || !countOk || stale}
      />
    </SettingsSection>
  );
}
