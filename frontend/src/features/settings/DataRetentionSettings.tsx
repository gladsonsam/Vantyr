import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { useState } from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { DaysRow } from "./components/DaysRow";
import { SaveBar } from "./components/SaveBar";
import { SettingsSection } from "./components/SettingsLayout";
import type { RetentionSettingsForm } from "./hooks/useRetentionSettings";
import { fmtDays, RETENTION_KINDS } from "./lib/retention";

function ShorteningDialog({
  form,
  open,
  onClose,
}: {
  form: RetentionSettingsForm;
  open: boolean;
  onClose: () => void;
}) {
  return (
    <AlertDialog
      open={open}
      onOpenChange={(next) => {
        if (!next && !form.saving) onClose();
      }}
    >
      <AlertDialogContent className="sm:max-w-md">
        <AlertDialogHeader>
          <AlertDialogTitle>Delete older data automatically?</AlertDialogTitle>
          <AlertDialogDescription>This can’t be undone.</AlertDialogDescription>
        </AlertDialogHeader>
        <ul className="flex flex-col gap-1 text-sm">
          {form.shortened.map(({ key, label }) => (
            <li key={key}>
              <span className="font-medium">{label}</span> older than{" "}
              {fmtDays(form.parsed![key].days)}
            </li>
          ))}
        </ul>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={form.saving}>Keep current limits</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={form.saving}
            onClick={() => {
              form.save();
              onClose();
            }}
          >
            {form.saving && <Spinner />} Save and delete older data
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function RetentionNotices({ form }: { form: RetentionSettingsForm }) {
  const { query } = form;
  if (!query.isError && !form.saveError) return null;
  return (
    <div className="flex flex-col gap-3 px-5 py-4">
      {query.isError && (
        <ActionNotice
          title="Couldn’t refresh these limits, so they may be out of date"
          action={<RetryButton onClick={() => void query.refetch()} pending={query.isFetching} />}
        />
      )}
      {form.saveError && (
        <Alert variant="destructive">
          <AlertDescription>Not saved. {form.saveError}</AlertDescription>
        </Alert>
      )}
    </div>
  );
}

/** The server-wide retention limits: an empty box keeps data forever, 1 to 36500 days deletes older data. */
export function DataRetentionSettings({
  form,
  isAdmin,
}: {
  form: RetentionSettingsForm;
  isAdmin: boolean;
}) {
  const [confirming, setConfirming] = useState(false);
  const { query } = form;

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
  // No form without the saved limits: empty boxes would read as "keep forever" and Save would erase the real ones.
  if (!form.saved || !form.fields || !form.parsed) {
    return (
      <LoadFailedCard
        message="Couldn’t load data retention"
        detail={query.error ? errorText(query.error) : undefined}
        onRetry={() => void query.refetch()}
      />
    );
  }

  const { fields, parsed } = form;
  const save = () => (form.shortened.length > 0 ? setConfirming(true) : form.save());

  return (
    <SettingsSection
      title="Keep data for"
      help="Older data is deleted automatically. A device can have its own limits in its settings."
    >
      <RetentionNotices form={form} />
      {RETENTION_KINDS.map(({ key, label }) => (
        <DaysRow
          key={key}
          label={label}
          value={fields[key]}
          placeholder="Forever"
          error={parsed[key].error}
          disabled={!isAdmin || form.saving}
          onChange={(value) => form.edit(key, value)}
        />
      ))}
      <SaveBar
        dirty={form.dirty || form.hasErrors}
        saving={form.saving}
        invalid={form.hasErrors}
        onSave={save}
        onDiscard={form.discard}
      />
      <ShorteningDialog form={form} open={confirming} onClose={() => setConfirming(false)} />
    </SettingsSection>
  );
}
