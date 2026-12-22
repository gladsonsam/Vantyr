import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Spinner } from "@vantyr/ui/components/spinner";
import { RecallSettingsFields } from "./RecallSettingsFields";
import { api, errorText } from "@/api";
import { recallKeys, recallQueries } from "@/api/queries/recall";
import { sameRecallSettings } from "../lib/captureStatus";
import { notify } from "@/app/providers/notifications";
import { SaveBar } from "@/features/settings/components/SaveBar";
import { SettingsCardBody, SettingsSection } from "@/features/settings/components/SettingsLayout";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import type { RecallSettings } from "@/api/types";

/**
 * Fleet-wide Recall capture settings.
 *
 * These endpoints have existed server-side since the capture-settings migration
 * with no client at all: cadence, quality, OCR and the kill switch were only
 * reachable by hand-rolling HTTP requests, which meant that in practice the fleet
 * ran whatever the defaults were and "stop recording this machine" wasn't a thing
 * an operator could do.
 *
 * Edits sit beside the saved copy (`null` = untouched) so a retry or refresh never overwrites what is
 * being typed; the saved copy is only ever what the server returned.
 */
function useCaptureSettings(isAdmin: boolean) {
  const queryClient = useQueryClient();
  const query = useQuery(recallQueries.settings());
  const saved = query.data ?? null;
  const [edits, setEdits] = useState<RecallSettings | null>(null);
  const settings = edits ?? saved;
  const dirty = Boolean(edits && saved && !sameRecallSettings(edits, saved));

  const mutation = useMutation({
    mutationFn: (next: RecallSettings) => api.recallSettingsPut(next),
    onSuccess: (stored) => {
      // The response is the stored row, so the form reflects what the server kept
      // rather than what was typed at it.
      queryClient.setQueryData(recallKeys.settings(), stored);
      setEdits(null);
      notify.success("Recall settings saved");
    },
  });

  return {
    query,
    settings,
    dirty,
    saving: mutation.isPending,
    saveError: mutation.error ? errorText(mutation.error) : null,
    edit: (patch: Partial<RecallSettings>) => {
      if (!settings) return;
      if (mutation.isError) mutation.reset();
      setEdits({ ...settings, ...patch });
    },
    discard: () => {
      mutation.reset();
      setEdits(null);
    },
    save: () => {
      if (!isAdmin || !settings || !dirty) return;
      mutation.mutate(settings);
    },
  };
}

/** The server-wide defaults for every device's screen history. */
export function RecallCaptureSettings({ isAdmin }: { isAdmin: boolean }) {
  const form = useCaptureSettings(isAdmin);
  const { query, settings } = form;

  if (query.isPending) {
    return (
      <SettingsSection title="Recall">
        <p
          role="status"
          className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground"
        >
          <Spinner /> Loading…
        </p>
      </SettingsSection>
    );
  }
  // No form without the saved values: defaults shown as if they were saved would be saved over the real ones.
  if (!settings) {
    return (
      <LoadFailedCard
        message="Couldn’t load Recall settings"
        detail={query.error ? errorText(query.error) : undefined}
        onRetry={() => void query.refetch()}
      />
    );
  }

  return (
    <SettingsSection
      title="Recall"
      help="Defaults for every device. Recording also needs the Recall module turned on at the device."
    >
      {query.isError && (
        <SettingsCardBody>
          <ActionNotice
            title="Couldn’t refresh these settings, so they may be out of date"
            action={<RetryButton onClick={() => void query.refetch()} pending={query.isFetching} />}
          />
        </SettingsCardBody>
      )}
      {form.saveError && (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertDescription>Not saved. {form.saveError}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      )}
      <RecallSettingsFields
        value={settings}
        onChange={form.edit}
        disabled={!isAdmin || form.saving}
      />
      <SaveBar
        dirty={form.dirty}
        saving={form.saving}
        onSave={form.save}
        onDiscard={form.discard}
      />
    </SettingsSection>
  );
}
