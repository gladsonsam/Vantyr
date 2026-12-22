import { useState } from "react";
import { Input } from "@vantyr/ui/components/input";
import { DNS_LIMITS, validateDnsSource, type DnsFieldError } from "@/api/dnsManagementValidation";
import type {
  DnsDesiredView,
  DnsListFormat,
  DnsOperation,
  DnsSubscriptionSource,
} from "@/api/types";
import { FormDialog } from "@/features/network/household/FormDialog";
import { errorAt, formatSecs, slugify, usePinnedBasis, type DnsEditor } from "./dnsEditor";
import { DnsBasisGuard, Field } from "./dnsManagementShared";
import { Choice } from "./SettingRow";

const FORMATS: { value: DnsListFormat; label: string }[] = [
  { value: "hosts", label: "Hosts file or domains" },
  { value: "abp", label: "Adblock" },
];

interface ListDraft {
  id: string;
  url: string;
  format: DnsListFormat;
  enabled: boolean;
  interval: number;
  maxStale: number | null;
  title: string;
  publisher: string;
  license: string;
}

const UNSPECIFIED = "Unspecified";

/** At most two days: the gateway drops its copy after three unless told otherwise. */
const INTERVALS = [21_600, 43_200, 86_400, 172_800];

const EMPTY_DRAFT: ListDraft = {
  id: "",
  url: "",
  format: "hosts",
  enabled: true,
  interval: DNS_LIMITS.defaultIntervalSecs,
  maxStale: null,
  title: "",
  publisher: UNSPECIFIED,
  license: UNSPECIFIED,
};

function draftOf(source: DnsSubscriptionSource): ListDraft {
  return {
    id: source.id,
    url: source.url,
    format: source.format,
    enabled: source.enabled,
    interval: source.interval_secs ?? DNS_LIMITS.defaultIntervalSecs,
    maxStale: source.max_stale_secs ?? null,
    title: source.metadata.title,
    publisher: source.metadata.publisher,
    license: source.metadata.license,
  };
}

function sourceOf(d: ListDraft): DnsSubscriptionSource {
  return {
    id: d.id.trim(),
    url: d.url.trim(),
    format: d.format,
    enabled: d.enabled,
    ...(d.interval !== DNS_LIMITS.defaultIntervalSecs ? { interval_secs: d.interval } : {}),
    ...(d.maxStale != null ? { max_stale_secs: d.maxStale } : {}),
    metadata: { title: d.title.trim(), publisher: d.publisher.trim(), license: d.license.trim() },
  };
}

function ListFormFields({
  draft,
  setDraft,
  errors,
  mode,
}: {
  draft: ListDraft;
  setDraft: (next: ListDraft) => void;
  errors: DnsFieldError[];
  mode: "add" | "edit";
}) {
  const err = (key: string) => errorAt(errors, `source.${key}`);
  const nameError =
    draft.title.length > 0
      ? (err("metadata.title") ??
        (draft.id === "" ? "Use letters or digits in the name." : err("id")))
      : null;
  // Keep an interval set elsewhere selectable instead of silently rounding it.
  const intervals = [...new Set([...INTERVALS, draft.interval])].sort((a, b) => a - b);
  return (
    <div className="grid gap-5">
      <Field label="Name" id={`${mode}-list-title`} error={nameError}>
        <Input
          id={`${mode}-list-title`}
          autoFocus
          value={draft.title}
          maxLength={DNS_LIMITS.maxTextLen}
          onChange={(e) =>
            setDraft({
              ...draft,
              title: e.target.value,
              ...(mode === "add" ? { id: slugify(e.target.value) } : {}),
            })
          }
        />
      </Field>
      {mode === "add" ? (
        <>
          <Field label="URL" id="add-list-url" error={draft.url.length > 0 ? err("url") : null}>
            <Input
              id="add-list-url"
              value={draft.url}
              placeholder="https://"
              onChange={(e) => setDraft({ ...draft, url: e.target.value })}
            />
          </Field>
          <Field label="Format" id="add-list-format">
            <Choice
              id="add-list-format"
              label="Format"
              value={draft.format}
              options={FORMATS}
              onChange={(format) => setDraft({ ...draft, format })}
            />
          </Field>
        </>
      ) : (
        <Field label="Update every" id="edit-list-interval" error={err("interval_secs")}>
          <Choice
            id="edit-list-interval"
            label="Update every"
            value={String(draft.interval)}
            options={intervals.map((secs) => ({ value: String(secs), label: formatSecs(secs) }))}
            onChange={(secs) => setDraft({ ...draft, interval: Number(secs) })}
          />
        </Field>
      )}
    </div>
  );
}

export function AddListDialog({
  editor,
  desired,
}: {
  editor: DnsEditor;
  desired: DnsDesiredView | null;
}) {
  const [draft, setDraft] = useState<ListDraft>(EMPTY_DRAFT);
  const { pinned, basis, stale, pin } = usePinnedBasis(desired, editor);
  const existing = pinned?.config.sources ?? [];
  const source = sourceOf(draft);
  const errors = validateDnsSource(source);
  if (existing.some((s) => s.id === source.id)) {
    // Client-side convenience only; the server decides (identical source is a no-op, a different one 409s).
    errors.push({ path: "source.id", message: "A list with this name already exists" });
  }
  const full = existing.length >= DNS_LIMITS.maxSources;
  return (
    <FormDialog
      trigger="Add list"
      title="Add a list"
      submitLabel="Add list"
      canSubmit={errors.length === 0 && !stale}
      disabledReason={full ? `At most ${DNS_LIMITS.maxSources} lists are allowed.` : undefined}
      onSubmit={async () => {
        const result = await editor.submit([{ op: "add_list", source }], basis);
        return result.changed ? undefined : { notice: "No changes" };
      }}
      onReset={() => setDraft(EMPTY_DRAFT)}
    >
      <DnsBasisGuard
        stale={stale}
        onOpen={() => {
          pin();
          setDraft(EMPTY_DRAFT);
        }}
        onReload={editor.reload}
      />
      <ListFormFields draft={draft} setDraft={setDraft} errors={errors} mode="add" />
    </FormDialog>
  );
}

export function EditListDialog({
  editor,
  desired,
  source,
  open,
  onOpenChange,
}: {
  editor: DnsEditor;
  desired: DnsDesiredView | null;
  source: DnsSubscriptionSource;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [draft, setDraft] = useState<ListDraft>(() => draftOf(source));
  const { pinned, basis, stale, pin } = usePinnedBasis(desired, editor);
  const errors = validateDnsSource(sourceOf(draft));
  // Diff against the snapshot the dialog opened with, not whatever the query shows now.
  const stored = draftOf(pinned?.config.sources.find((s) => s.id === source.id) ?? source);
  const patch: Extract<DnsOperation, { op: "set_list" }>["patch"] = {};
  if (draft.interval !== stored.interval) patch.interval_secs = draft.interval;
  if (draft.title.trim() !== stored.title) {
    patch.metadata = {
      title: draft.title.trim(),
      publisher: stored.publisher,
      license: stored.license,
    };
  }
  const changed = Object.keys(patch).length > 0;
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={`Edit ${source.metadata.title}`}
      submitLabel="Save"
      canSubmit={errors.length === 0 && changed && !stale}
      onSubmit={async () => {
        const result = await editor.submit([{ op: "set_list", id: source.id, patch }], basis);
        return result.changed ? undefined : { notice: "No changes" };
      }}
      onReset={() => setDraft(draftOf(source))}
    >
      <DnsBasisGuard
        stale={stale}
        onOpen={() => {
          pin();
          setDraft(draftOf(source));
        }}
        onReload={editor.reload}
      />
      <ListFormFields draft={draft} setDraft={setDraft} errors={errors} mode="edit" />
    </FormDialog>
  );
}
