import { useId, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { ArrowRight, Check, CircleAlert, Pencil, Plus, Signpost, Trash2 } from "lucide-react";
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
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { api } from "@/api";
import { dnsKeys } from "@/api/queries/dnsManagement";
import type { DnsDesiredView, DnsLocalRecord } from "@/api/types";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { EmptyState } from "@/components/common/EmptyState";
import { ConfirmButton } from "./SettingsActionBar";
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
const REPORT_MAX_AGE_MS = 120_000;

export function DnsRedirectsPage() {
  return (
    <RequireDnsManagement>
      {({ householdId, desired, editor, supported }) =>
        supported.local_records ? (
          <Redirects householdId={householdId} desired={desired} editor={editor} />
        ) : (
          <EmptyState
            title="Redirects need an update"
            description="Update the server and gateway to manage redirects here."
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
  const [editing, setEditing] = useState<number | "new" | null>(null);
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
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-sm text-muted-foreground">
          Send a name to an address you choose, like nas.home to 192.168.1.20.
        </p>
        {records.length ? (
          <Button
            disabled={locked || records.length >= MAX_REDIRECTS}
            onClick={() => setEditing("new")}
          >
            <Plus /> Add redirect
          </Button>
        ) : null}
      </div>
      {records.length === 0 ? (
        <EmptyState
          title="No redirects yet"
          description="Your first one here replaces any redirects set in the gateway’s own configuration file."
          icon={<Signpost className="size-5" />}
          iconVariant="icon"
          action={
            <Button disabled={locked} onClick={() => setEditing("new")}>
              <Plus /> Add redirect
            </Button>
          }
        />
      ) : (
        <div className="overflow-hidden rounded-xl border border-border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Goes to</TableHead>
                <TableHead>
                  <span className="sr-only">Actions</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {records.map((record, index) => {
                const name = redirectName(record);
                return (
                  <TableRow key={`${record.name}:${record.type}:${redirectTarget(record)}`}>
                    <TableCell className="max-w-64 truncate font-medium" title={name}>
                      {name}
                    </TableCell>
                    <TableCell className="max-w-64 truncate" title={redirectTarget(record)}>
                      <ArrowRight
                        className="mr-2 inline size-3.5 text-muted-foreground"
                        aria-hidden="true"
                      />
                      <span className="tabular-nums">{redirectTarget(record)}</span>
                    </TableCell>
                    <TableCell className="py-1.5 text-right">
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={`Edit ${name}`}
                        disabled={locked}
                        onClick={() => setEditing(index)}
                      >
                        <Pencil />
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={`Remove ${name}`}
                        disabled={locked}
                        onClick={() => setRemoving(index)}
                      >
                        <Trash2 />
                      </Button>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      )}
      {saved !== undefined ? (
        <div className="flex flex-wrap items-center justify-between gap-3">
          <DeliveryStatus householdId={householdId} version={desired?.config_version ?? 0} />
          <ConfirmButton
            label="Use the gateway’s own list"
            title="Go back to the gateway’s own list?"
            body="Every redirect here is removed."
            confirmLabel="Remove and go back"
            disabled={locked}
            onConfirm={() => editor.run([{ op: "reset_local_records" }], editor.expectedVersion)}
          />
        </div>
      ) : null}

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

/** Saving is not the same as working: this says whether a gateway has picked the list up. */
function DeliveryStatus({ householdId, version }: { householdId: string; version: number }) {
  const status = useQuery({
    queryKey: dnsKeys.status(householdId),
    queryFn: () => api.dnsStatus(householdId),
    refetchInterval: 5000,
  });
  if (!status.data) return <span />;
  const { gateways } = status.data;
  const failed = gateways.some((gateway) => gateway.status?.applied?.last_error);
  const active = gateways.some(
    (gateway) =>
      gateway.status?.applied?.config_version === version &&
      !gateway.status.applied.last_error &&
      status.dataUpdatedAt - Date.parse(gateway.status.received_at) < REPORT_MAX_AGE_MS,
  );
  return (
    <p role="status" className="flex items-center gap-2 text-sm text-muted-foreground">
      {active ? (
        <>
          <Check className="size-4 text-success" aria-hidden="true" /> In use on your gateway
        </>
      ) : failed ? (
        <>
          <CircleAlert className="size-4 text-destructive" aria-hidden="true" />
          <Link to="/network/dns/status" className="underline underline-offset-4">
            The gateway couldn’t apply the latest changes
          </Link>
        </>
      ) : (
        <Link to="/network/dns/status" className="underline-offset-4 hover:underline">
          Saved. Waiting for the gateway to pick it up
        </Link>
      )}
    </p>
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
