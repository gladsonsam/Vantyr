import { useState } from "react";
import { ListFilter, Pencil, RefreshCw, Search, Trash2 } from "lucide-react";
import { isApiError } from "@/api";
import { useDnsStatus, useRefreshDnsList } from "@/api/queries/dnsManagement";
import { DNS_LIMITS, validateDnsSource, type DnsFieldError } from "@/api/dnsManagementValidation";
import type {
  DnsDesiredView,
  DnsGatewayStatus,
  DnsListFormat,
  DnsOperation,
  DnsRefreshResult,
  DnsSourceStatus,
  DnsSubscriptionSource,
} from "@/api/types";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { StatStrip, StatStripDivider, StatStripItem } from "@/components/common/StatStrip";
import { RowMenu } from "@/features/network/components/RowMenu";
import { DropdownMenuItem, DropdownMenuSeparator } from "@vantyr/ui/components/dropdown-menu";
import { FormDialog } from "@/features/network/household/FormDialog";
import { Input } from "@vantyr/ui/components/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { DnsBasisGuard, ToneText, Field } from "./dnsManagementShared";
import { usePinnedBasis } from "./dnsEditor";
import { errorAt, formatSecs, slugify, type DnsEditor } from "./dnsEditor";

const FORMAT_LABEL: Record<DnsListFormat, string> = { hosts: "Hosts", abp: "Adblock (ABP)" };

const FORMAT_HELP =
  "Supported: hosts files, domains, wildcards, Adblock domain rules, exceptions, bounded hostname regular expressions, and supported $dnsrewrite rules. Browser context, URL paths and cosmetic rules are not supported. An unsupported rule rejects the update and keeps the last working list.";

/* ---------------------------------------------------------------- status */

function sourceStatusFor(statuses: DnsGatewayStatus[] | undefined, id: string) {
  if (!statuses) return { kind: "loading" as const };
  if (statuses.length === 0) return { kind: "none" as const };
  if (statuses.length > 1) return { kind: "many" as const };
  const gateway = statuses[0]!;
  if (!gateway.status) return { kind: "none" as const };
  const source = gateway.status.sources.find((s) => s.id === id);
  return source
    ? { kind: "one" as const, source, reportedVersion: gateway.status.config_version }
    : { kind: "unreported" as const, reportedVersion: gateway.status.config_version };
}

function DownloadText({ source }: { source: DnsSourceStatus }) {
  const rules = source.rule_count != null ? ` / ${source.rule_count.toLocaleString()} rules` : "";
  const fetched = source.fetched_at ? (
    <>
      {" / fetched "}
      <TimeAgo iso={source.fetched_at} />
    </>
  ) : null;
  const error = source.last_error ? (
    <span className="ml-1 text-muted-foreground" title={source.last_error}>
      / {source.last_error.length > 80 ? `${source.last_error.slice(0, 80)}…` : source.last_error}
    </span>
  ) : null;
  switch (source.download) {
    case "fresh":
      return (
        <ToneText tone="success">
          <span>
            Fresh{rules}
            {fetched}
          </span>
        </ToneText>
      );
    case "stale":
      return (
        <ToneText tone="warning">
          <span>
            Stale{rules}
            {fetched}
          </span>
        </ToneText>
      );
    case "failed_with_last_good":
      return (
        <ToneText tone="warning">
          <span>
            Last fetch failed, using the last good copy{rules}
            {fetched}
            {error}
          </span>
        </ToneText>
      );
    case "never_fetched":
      return <ToneText tone="muted">Not fetched yet</ToneText>;
    case "disabled":
      return <ToneText tone="muted">Disabled</ToneText>;
    case "quarantined":
      return (
        <ToneText tone="destructive">
          <span>Quarantined{error}</span>
        </ToneText>
      );
    default:
      return (
        <ToneText tone="destructive">
          <span>No usable copy{error}</span>
        </ToneText>
      );
  }
}

function RowStatus({
  statuses,
  source,
  desiredVersion,
}: {
  statuses: DnsGatewayStatus[] | undefined;
  source: DnsSubscriptionSource;
  desiredVersion: number;
}) {
  const s = sourceStatusFor(statuses, source.id);
  switch (s.kind) {
    case "loading":
      return null;
    case "none":
      return <span className="text-muted-foreground">No gateway report yet</span>;
    case "many":
      return <span className="text-muted-foreground">See delivery status</span>;
    case "unreported":
      return (
        <span className="text-muted-foreground">
          Not in the gateway’s last report (version {s.reportedVersion})
        </span>
      );
    case "one":
      return (
        <>
          <DownloadText source={s.source} />
          {s.reportedVersion !== desiredVersion ? (
            <span className="ml-2 text-muted-foreground">
              / reported for version {s.reportedVersion}
            </span>
          ) : null}
        </>
      );
  }
}

/* ---------------------------------------------------------------- form */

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
          <Field label="Format" id="add-list-format" help={FORMAT_HELP}>
            <Select
              value={draft.format}
              onValueChange={(v) => setDraft({ ...draft, format: v as DnsListFormat })}
            >
              <SelectTrigger id="add-list-format" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="hosts">{FORMAT_LABEL.hosts}</SelectItem>
                <SelectItem value="abp">{FORMAT_LABEL.abp}</SelectItem>
              </SelectContent>
            </Select>
          </Field>
        </>
      ) : (
        <Field label="Update every" id="edit-list-interval" error={err("interval_secs")}>
          <Select
            value={String(draft.interval)}
            onValueChange={(v) => setDraft({ ...draft, interval: Number(v) })}
          >
            <SelectTrigger id="edit-list-interval" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {intervals.map((secs) => (
                <SelectItem key={secs} value={String(secs)}>
                  {formatSecs(secs)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
    </div>
  );
}

function AddListDialog({ editor, desired }: { editor: DnsEditor; desired: DnsDesiredView | null }) {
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
      title="Add a filter list"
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

function EditListDialog({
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

/* ---------------------------------------------------------------- rows */

type RefreshNote = { kind: "ok"; result: DnsRefreshResult } | { kind: "error"; message: string };

function ListRow({
  source,
  editor,
  statuses,
  desiredVersion,
  desired,
  refreshing,
  note,
  onRefresh,
}: {
  source: DnsSubscriptionSource;
  editor: DnsEditor;
  statuses: DnsGatewayStatus[] | undefined;
  desiredVersion: number;
  desired: DnsDesiredView | null;
  refreshing: boolean;
  note: RefreshNote | undefined;
  onRefresh: () => void;
}) {
  const interval = source.interval_secs ?? DNS_LIMITS.defaultIntervalSecs;
  const { title, publisher, license } = source.metadata;
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState(false);
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 px-5 py-3.5">
      <div className="min-w-0 flex-1 space-y-0.5">
        <div className="flex flex-wrap items-baseline gap-x-3">
          <span className="text-sm font-medium">{title}</span>
          <span className="text-[0.8125rem]">
            <RowStatus statuses={statuses} source={source} desiredVersion={desiredVersion} />
          </span>
        </div>
        <div className="text-[0.8125rem] text-muted-foreground">
          {[
            FORMAT_LABEL[source.format],
            `updates every ${formatSecs(interval)}`,
            ...[publisher, license].filter((v) => v !== UNSPECIFIED),
          ].join(" / ")}
        </div>
        {note ? (
          <div
            role="status"
            className={`text-[0.8125rem] ${note.kind === "error" ? "text-destructive" : "text-muted-foreground"}`}
          >
            {note.kind === "error" ? (
              note.message
            ) : (
              <>
                {note.result.created ? "Refresh requested" : "Refresh already requested"} (expires{" "}
                <TimeAgo iso={note.result.expires_at} />
                ). It does not mean the list was downloaded.
              </>
            )}
          </div>
        ) : null}
      </div>
      <div className="flex items-center gap-1.5">
        <Switch
          aria-label={`${title} enabled`}
          checked={source.enabled}
          disabled={editor.busy || editor.conflict}
          onCheckedChange={(checked) =>
            void editor.run(
              [{ op: "set_list", id: source.id, patch: { enabled: checked } }],
              desiredVersion,
            )
          }
        />
        <RowMenu name={title}>
          <DropdownMenuItem disabled={!source.enabled || refreshing} onClick={onRefresh}>
            <RefreshCw /> {source.enabled ? "Refresh now" : "Refresh (enable the list first)"}
          </DropdownMenuItem>
          <DropdownMenuItem onClick={() => setEditing(true)}>
            <Pencil /> Edit
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem
            variant="destructive"
            disabled={editor.busy || editor.conflict}
            onClick={() => setRemoving(true)}
          >
            <Trash2 /> Remove
          </DropdownMenuItem>
        </RowMenu>
        <EditListDialog
          key={source.id}
          editor={editor}
          desired={desired}
          source={source}
          open={editing}
          onOpenChange={setEditing}
        />
        <ConfirmDeleteDialog
          open={removing}
          pending={editor.busy}
          title={`Remove ${title}?`}
          onClose={() => setRemoving(false)}
          onConfirm={() =>
            void editor
              .run([{ op: "remove_list", id: source.id }], desiredVersion)
              .then(() => setRemoving(false))
          }
        />
      </div>
    </div>
  );
}

/** Filter-list subscriptions. A saved list is a proposal: gateways download and apply it themselves. */
export function DnsListsCard({
  householdId,
  desired,
  editor,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const status = useDnsStatus(householdId);
  const refresh = useRefreshDnsList(householdId);
  const [notes, setNotes] = useState<Record<string, RefreshNote>>({});
  const sources = desired?.config.sources ?? [];
  const [show, setShow] = useState<"all" | "enabled" | "off">("all");
  const [query, setQuery] = useState("");

  const requestRefresh = (id: string) => {
    refresh.mutate(id, {
      onSuccess: (result) => setNotes((n) => ({ ...n, [id]: { kind: "ok", result } })),
      onError: (e) =>
        setNotes((n) => ({
          ...n,
          [id]: {
            kind: "error",
            // Server text verbatim (404 unknown list, 409 disabled), including any global rate-limit message.
            message:
              isApiError(e) && e.status === 429 && e.retryAfterSecs != null
                ? `${e.message} Try again in ${e.retryAfterSecs} seconds.`
                : e instanceof Error
                  ? e.message
                  : "Request failed",
          },
        })),
    });
  };

  const enabledCount = sources.filter((s) => s.enabled).length;
  const needle = query.trim().toLowerCase();
  const shown = sources.filter(
    (s) =>
      (show === "all" || (show === "enabled") === s.enabled) &&
      (needle === "" ||
        [s.id, s.metadata.title, s.metadata.publisher].some((t) =>
          t.toLowerCase().includes(needle),
        )),
  );
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <StatStrip>
          <StatStripItem
            icon={ListFilter}
            value={sources.length}
            label="lists"
            active={show === "all"}
            onClick={() => setShow("all")}
          />
          <StatStripDivider />
          <StatStripItem
            value={enabledCount}
            label="enabled"
            tone="text-success"
            active={show === "enabled"}
            onClick={() => setShow(show === "enabled" ? "all" : "enabled")}
          />
          <StatStripDivider />
          <StatStripItem
            value={sources.length - enabledCount}
            label="off"
            active={show === "off"}
            onClick={() => setShow(show === "off" ? "all" : "off")}
          />
        </StatStrip>
        {sources.length > 0 ? (
          <div className="relative w-full sm:w-64">
            <Search
              className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground"
              aria-hidden="true"
            />
            <Input
              aria-label="Search lists"
              placeholder="Search lists"
              className="h-8 pl-8"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
        ) : null}
      </div>
      <SettingsSection
        title="Filter lists"
        icon={<ListFilter />}
        help="Lists are downloaded by the gateway on a schedule. Saving here records what you want; only a gateway report says what it downloaded and applied. The config version is its own counter, not the policy revision."
        action={
          <>
            <span className="text-[0.8125rem] text-muted-foreground">
              {desired ? `Version ${desired.config_version} / Saved` : "Nothing saved yet"}
            </span>
            {sources.length > 0 ? <AddListDialog editor={editor} desired={desired} /> : null}
          </>
        }
      >
        {sources.length === 0 ? (
          <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-4">
            <p className="text-sm text-muted-foreground">No lists configured yet.</p>
            <AddListDialog editor={editor} desired={desired} />
          </div>
        ) : shown.length === 0 ? (
          <p className="px-5 py-4 text-sm text-muted-foreground">No lists match.</p>
        ) : (
          shown.map((source) => (
            <ListRow
              key={source.id}
              source={source}
              editor={editor}
              statuses={status.data?.gateways}
              desiredVersion={desired?.config_version ?? 0}
              desired={desired}
              refreshing={refresh.isPending && refresh.variables === source.id}
              note={notes[source.id]}
              onRefresh={() => requestRefresh(source.id)}
            />
          ))
        )}
      </SettingsSection>
    </div>
  );
}
