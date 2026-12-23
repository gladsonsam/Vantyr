import { useId, useState, type FormEvent } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowRight, Pencil, Plus, Signpost, Trash2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Field, FieldError, FieldLabel } from "@vantyr/ui/components/field";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import type { DnsDesiredView, DnsLocalRecord } from "@/api/types";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { EmptyState } from "@/components/common/EmptyState";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { ApplyingText, GatewayNotice } from "@/features/network/dns-status/GatewayNotice";
import { useGatewayProgress } from "@/features/network/gateways/useGatewayStatus";
import { ResetMenu } from "./SettingsActionBar";
import { RequireDnsManagement } from "./dnsManagementContext";
import type { DnsEditor } from "./dnsEditor";
import {
  EMPTY_REDIRECT,
  formOfRedirect,
  recordOfForm,
  redirectName,
  redirectProblem,
  redirectTarget,
  type RedirectForm,
  type RedirectProblem,
} from "./dnsRedirects";

const MAX_REDIRECTS = 128;

export function DnsRedirectsPage() {
  return (
    <RequireDnsManagement>
      {({ householdId, desired, editor, supported }) =>
        supported.local_records ? (
          <Redirects householdId={householdId} desired={desired} editor={editor} />
        ) : (
          <EmptyState
            title="Update Vantyr to use redirects"
            icon={<Signpost className="size-5" />}
            iconVariant="icon"
          />
        )
      }
    </RequireDnsManagement>
  );
}

function Redirects({
  householdId,
  desired,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.local_records;
  const records = saved ?? [];
  const progress = useGatewayProgress(householdId);
  const [params, setParams] = useSearchParams();
  const [picked, setPicked] = useState<number | "new" | null>(null);
  // "Add redirect" elsewhere opens this page with ?add=1.
  const adding = params.has("add");
  const editing = adding ? "new" : picked;
  const setEditing = (next: number | "new" | null) => {
    setPicked(next);
    if (!adding) return;
    params.delete("add");
    setParams(params, { replace: true });
  };
  const [removing, setRemoving] = useState<number | null>(null);
  const locked = editor.busy || editor.conflict;
  const save = (next: DnsLocalRecord[]) =>
    editor.run([{ op: "set_local_records", records: next }], editor.expectedVersion);
  const remove = async () => {
    await save(records.filter((_, i) => i !== removing));
    setRemoving(null);
  };
  const removed = removing === null ? undefined : records[removing];

  return (
    <div className="space-y-6">
      {saved ? <GatewayNotice progress={progress} /> : null}
      <SectionCard
        rows
        title="Redirects"
        count={records.length || undefined}
        help={
          saved
            ? undefined
            : "Your first redirect replaces any set in the gateway’s own configuration file."
        }
        action={
          <RedirectActions
            managed={saved != null}
            count={records.length}
            progress={progress}
            editor={editor}
            onAdd={() => setEditing("new")}
          />
        }
      >
        {records.length === 0 ? <SectionEmpty>No redirects yet</SectionEmpty> : null}
        {records.map((record, index) => (
          <RedirectRow
            key={`${record.name}:${record.type}:${redirectTarget(record)}`}
            record={record}
            locked={locked}
            onEdit={() => setEditing(index)}
            onRemove={() => setRemoving(index)}
          />
        ))}
      </SectionCard>

      {editing !== null ? (
        <RedirectDialog
          records={records}
          index={editing === "new" ? records.length : editing}
          editor={editor}
          onClose={() => setEditing(null)}
          onSave={save}
        />
      ) : null}
      <ConfirmDeleteDialog
        open={removed !== undefined}
        pending={editor.busy}
        title={removed ? `Remove ${redirectName(removed)}?` : "Remove redirect?"}
        confirmLabel="Remove"
        onClose={() => setRemoving(null)}
        onConfirm={() => void remove()}
      />
    </div>
  );
}

function RedirectActions({
  managed,
  count,
  progress,
  editor,
  onAdd,
}: {
  /** The list is kept here, not in the gateway's own file. */
  managed: boolean;
  count: number;
  progress: ReturnType<typeof useGatewayProgress>;
  editor: DnsEditor;
  onAdd: () => void;
}) {
  const locked = editor.busy || editor.conflict;
  const full = count >= MAX_REDIRECTS;
  return (
    <>
      {managed ? <ApplyingText progress={progress} /> : null}
      {managed ? (
        <ResetMenu
          name="redirects"
          label="Use the gateway’s own list"
          title="Go back to the gateway’s own list?"
          body="Every redirect here is removed."
          confirmLabel="Remove and go back"
          disabled={locked}
          onConfirm={() => editor.run([{ op: "reset_local_records" }], editor.expectedVersion)}
        />
      ) : null}
      <Button
        size="sm"
        disabled={locked || full}
        title={full ? `At most ${MAX_REDIRECTS} redirects` : undefined}
        onClick={onAdd}
      >
        <Plus /> Add redirect
      </Button>
    </>
  );
}

function RedirectRow({
  record,
  locked,
  onEdit,
  onRemove,
}: {
  record: DnsLocalRecord;
  locked: boolean;
  onEdit: () => void;
  onRemove: () => void;
}) {
  const name = redirectName(record);
  const target = redirectTarget(record);
  return (
    <div className="grid grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)_auto] items-center gap-x-4 py-2 pr-3 pl-5 text-sm hover:bg-muted/30">
      <span className="truncate font-medium" title={name}>
        {name}
      </span>
      <ArrowRight className="size-4 text-muted-foreground" aria-label="goes to" />
      <span className="truncate tabular-nums" title={target}>
        {target}
      </span>
      <span className="flex">
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={`Edit ${name}`}
          title="Edit"
          disabled={locked}
          onClick={onEdit}
        >
          <Pencil />
        </Button>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={`Remove ${name}`}
          title="Remove"
          disabled={locked}
          onClick={onRemove}
        >
          <Trash2 />
        </Button>
      </span>
    </div>
  );
}

function RedirectDialog({
  records,
  index,
  editor,
  onClose,
  onSave,
}: {
  records: DnsLocalRecord[];
  /** `records.length` adds a new one. */
  index: number;
  editor: DnsEditor;
  onClose: () => void;
  onSave: (next: DnsLocalRecord[]) => Promise<boolean>;
}) {
  const id = useId();
  const existing = records[index];
  const [form, setForm] = useState<RedirectForm>(() =>
    existing ? formOfRedirect(existing) : EMPTY_REDIRECT,
  );
  const [problem, setProblem] = useState<RedirectProblem | null>(null);
  const change = (patch: Partial<RedirectForm>) => {
    setForm((current) => ({ ...current, ...patch }));
    setProblem(null);
  };
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const next = [...records];
    next[index] = recordOfForm(form);
    const found = redirectProblem(form, next, index);
    setProblem(found);
    if (!found && (await onSave(next))) onClose();
  };
  const errorFor = (field: RedirectProblem["field"]) =>
    problem?.field === field ? <FieldError>{problem.message}</FieldError> : null;
  return (
    <Dialog open onOpenChange={(open) => (open || editor.busy ? undefined : onClose())}>
      <DialogContent className="sm:max-w-md">
        <form onSubmit={(event) => void submit(event)} className="grid gap-5" noValidate>
          <DialogHeader>
            <DialogTitle>{existing ? "Edit redirect" : "Add redirect"}</DialogTitle>
          </DialogHeader>
          <Field data-invalid={problem?.field === "name" || undefined}>
            <FieldLabel htmlFor={`${id}-name`}>Name</FieldLabel>
            <Input
              id={`${id}-name`}
              autoFocus
              placeholder="nas.home"
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              aria-invalid={problem?.field === "name"}
              value={form.name}
              onChange={(event) => change({ name: event.target.value })}
            />
            {errorFor("name")}
          </Field>
          <Field data-invalid={problem?.field === "target" || undefined}>
            <FieldLabel htmlFor={`${id}-target`}>Goes to</FieldLabel>
            <Input
              id={`${id}-target`}
              placeholder="IP address or name"
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              aria-invalid={problem?.field === "target"}
              value={form.target}
              onChange={(event) => change({ target: event.target.value })}
            />
            {errorFor("target")}
          </Field>
          {errorFor("ttl")}
          {editor.error ? <FieldError>{editor.error}</FieldError> : null}
          <DialogFooter>
            <Button type="button" variant="outline" disabled={editor.busy} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={editor.busy || editor.conflict}>
              {editor.busy ? <Spinner /> : null}
              {existing ? "Save" : "Add redirect"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
