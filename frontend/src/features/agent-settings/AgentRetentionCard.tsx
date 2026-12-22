import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RotateCcw } from "lucide-react";
import { api, errorText } from "@/api";
import { settingsKeys, settingsQueries } from "@/api/queries/settings";
import type { RetentionPolicy } from "@/api/types";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { Spinner } from "@vantyr/ui/components/spinner";
import { notify } from "@/app/providers/notifications";
import { DaysRow } from "@/features/settings/components/DaysRow";
import { SaveBar } from "@/features/settings/components/SaveBar";
import { SettingsCardBody, SettingsSection } from "@/features/settings/components/SettingsLayout";
import { useServerDraft } from "@/hooks/useServerDraft";
import {
  daysToField,
  fieldToDays,
  parseRetentionField,
  retentionDefaultPlaceholder,
} from "./retentionForm";

type RetentionKey = keyof RetentionPolicy;
type RetentionFields = Record<RetentionKey, string>;

/** Labelled like the tools that show the data, so "Websites" here is the Websites tool. */
const KINDS: { key: RetentionKey; label: string }[] = [
  { key: "keylog_days", label: "Keystrokes" },
  { key: "window_days", label: "App windows" },
  { key: "url_days", label: "Websites" },
];

const NO_RETENTION_FIELDS: RetentionFields = { keylog_days: "", window_days: "", url_days: "" };

function toRetentionFields({ override }: { override: RetentionPolicy | null }): RetentionFields {
  return {
    keylog_days: daysToField(override?.keylog_days),
    window_days: daysToField(override?.window_days),
    url_days: daysToField(override?.url_days),
  };
}

function sameFields(a: RetentionFields, b: RetentionFields) {
  return KINDS.every(({ key }) => a[key].trim() === b[key].trim());
}

function useRetentionForm(agentId: string, isAdmin: boolean) {
  const queryClient = useQueryClient();
  const query = useQuery(settingsQueries.agentRetention(agentId));

  // Override fields are edited locally; every fresh server copy (load or save) re-seeds them.
  const [fields, setFields] = useServerDraft(
    query.data,
    query.dataUpdatedAt,
    toRetentionFields,
    NO_RETENTION_FIELDS,
  );
  const saved = query.data ? toRetentionFields(query.data) : NO_RETENTION_FIELDS;
  const [formError, setFormError] = useState<string | null>(null);

  /** `null` clears the overrides. */
  const save = useMutation({
    mutationFn: (body: RetentionPolicy | null) =>
      body ? api.retentionAgentPut(agentId, body) : api.retentionAgentDelete(agentId),
    onSuccess: (res, body) => {
      queryClient.setQueryData(settingsKeys.agentRetention(agentId), res);
      notify.success(body ? "Retention saved" : "Using the default retention");
    },
  });

  const parsed = useMemo(
    () => ({
      keylog_days: parseRetentionField(fields.keylog_days, "agent"),
      window_days: parseRetentionField(fields.window_days, "agent"),
      url_days: parseRetentionField(fields.url_days, "agent"),
    }),
    [fields],
  );

  const settle = () => {
    setFormError(null);
    if (save.isError) save.reset();
  };

  const failure = save.error ?? query.error;
  return {
    query,
    fields,
    parsed,
    dirty: !sameFields(fields, saved),
    hasErrors: KINDS.some(({ key }) => parsed[key].error),
    saving: save.isPending,
    error: formError ?? (failure ? errorText(failure) : null),
    edit: (key: RetentionKey, value: string) => {
      settle();
      setFields((prev) => ({ ...prev, [key]: value }));
    },
    discard: () => {
      settle();
      setFields(saved);
    },
    saveOverrides: () => {
      if (!isAdmin) return;
      setFormError(null);
      save.reset();
      try {
        save.mutate({
          keylog_days: fieldToDays(fields.keylog_days, "agent"),
          window_days: fieldToDays(fields.window_days, "agent"),
          url_days: fieldToDays(fields.url_days, "agent"),
        });
      } catch (e) {
        setFormError(e instanceof Error ? e.message : String(e));
      }
    },
    clearOverrides: () => {
      if (!isAdmin) return;
      setFormError(null);
      save.mutate(null);
    },
  };
}

/** Per-agent retention overrides (empty = the default, 0 = forever). Admin only. */
export function AgentRetentionCard({ agentId, isAdmin }: { agentId: string; isAdmin: boolean }) {
  const form = useRetentionForm(agentId, isAdmin);
  const { query, fields, parsed, error } = form;

  if (query.isPending) {
    return (
      <SettingsSection title="Keep data for">
        <p
          role="status"
          className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground"
        >
          <Spinner /> Loading…
        </p>
      </SettingsSection>
    );
  }
  // Never show an empty form when the load failed: blank boxes read as "no overrides" and Save would clear them.
  if (!query.data) {
    return (
      <LoadFailedCard
        message="Couldn’t load retention"
        detail={query.error ? errorText(query.error) : undefined}
        onRetry={() => void query.refetch()}
      />
    );
  }

  const { global, override } = query.data;
  const locked = form.saving || !isAdmin;

  return (
    <SettingsSection
      title="Keep data for"
      help="Older data is deleted automatically. Leave a box empty to use the default; 0 keeps data forever."
      action={
        isAdmin && override !== null && !form.dirty ? (
          <Button variant="outline" size="sm" disabled={form.saving} onClick={form.clearOverrides}>
            Use defaults
          </Button>
        ) : undefined
      }
    >
      {error ? (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      ) : null}
      {KINDS.map(({ key, label }) => (
        <DaysRow
          key={key}
          label={label}
          value={fields[key]}
          placeholder={retentionDefaultPlaceholder(global[key])}
          error={parsed[key].error}
          disabled={locked}
          onChange={(value) => form.edit(key, value)}
          action={
            fields[key].trim() && !locked ? (
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-muted-foreground"
                aria-label={`Use the default for ${label}`}
                title="Use the default"
                onClick={() => form.edit(key, "")}
              >
                <RotateCcw />
              </Button>
            ) : undefined
          }
        />
      ))}
      <SaveBar
        dirty={form.dirty}
        saving={form.saving}
        invalid={form.hasErrors}
        onSave={form.saveOverrides}
        onDiscard={form.discard}
      />
    </SettingsSection>
  );
}
