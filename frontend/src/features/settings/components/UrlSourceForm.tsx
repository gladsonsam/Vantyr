import { zodResolver } from "@hookform/resolvers/zod";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { notify } from "@/app/providers/notifications";
import { InputField } from "@/components/common/form/fields";
import { useServerForm } from "@/hooks/useServerForm";
import { DEFAULT_SOURCE_URL, type UrlCategorizationStatus } from "../hooks/useUrlCategorization";
import { sourceUrlSchema, type SourceUrlValues } from "../lib/urlCategorizationSchemas";

/**
 * Where the UT1 lists are downloaded from. Edited here and only sent when "Save source URL" is
 * pressed; the buttons only appear once it has changed.
 */
export function UrlSourceForm({
  status,
  version,
  saving,
  onSave,
}: {
  status: UrlCategorizationStatus | null;
  /** Changes whenever a fresh status arrives; re-seeds the field. */
  version: number;
  saving: boolean;
  /** Resolves true once the server accepted the URL. */
  onSave: (sourceUrl: string) => Promise<boolean>;
}) {
  const form = useServerForm<SourceUrlValues, UrlCategorizationStatus>({
    resolver: zodResolver(sourceUrlSchema),
    data: status ?? undefined,
    version,
    toValues: (s) => ({ source_url: s.settings.source_url }),
    initial: { source_url: DEFAULT_SOURCE_URL },
  });
  const { isDirty } = form.formState;

  const submit = form.handleSubmit(async (values) => {
    if (await onSave(values.source_url)) notify.success("List source saved");
  });

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-3">
      <InputField
        control={form.control}
        name="source_url"
        id="urlcat-source"
        label="Archive URL"
        disabled={saving}
        className="h-9"
        inputMode="url"
        autoComplete="off"
        spellCheck={false}
      />
      {isDirty ? (
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" disabled={saving} onClick={() => form.reset()}>
            Discard
          </Button>
          <Button type="submit" disabled={saving}>
            {saving && <Spinner />} Save
          </Button>
        </div>
      ) : null}
    </form>
  );
}
