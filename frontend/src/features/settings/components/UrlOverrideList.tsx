import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { useState } from "react";
import { Search, Trash2, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@vantyr/ui/components/input-group";
import { Spinner } from "@vantyr/ui/components/spinner";
import { fmtDateTime } from "@/lib/utils";
import { humanize } from "../lib/categoryDraft";

export type UrlOverrideRow = {
  id: number;
  kind: "domain" | "url";
  value: string;
  category_key: string;
  category_label: string;
  note: string;
  created_at: string;
};

/** The server returns at most this many overrides per search. */
export const OVERRIDE_LIMIT = 500;

const KIND_LABEL = { domain: "Domain", url: "URL prefix" } as const;
const rowKey = (row: UrlOverrideRow) => `${row.kind}-${row.id}`;

/** The saved overrides: search and one row each with an in-row delete confirmation. */
export function UrlOverrideList({
  rows,
  search,
  onSearch,
  loading,
  firstLoad,
  loadError,
  hasRows,
  onRetry,
  onDelete,
  deleting,
}: {
  rows: UrlOverrideRow[];
  search: string;
  onSearch: (value: string) => void;
  /** A (re)load is in flight. */
  loading: boolean;
  /** Nothing has loaded yet. */
  firstLoad: boolean;
  /** Why the last load failed; with rows present they are what was loaded before. */
  loadError: string | null;
  hasRows: boolean;
  onRetry: () => void;
  onDelete: (row: UrlOverrideRow) => Promise<void>;
  deleting: boolean;
}) {
  const [confirming, setConfirming] = useState<string | null>(null);
  const failedEmpty = !!loadError && !hasRows;

  return (
    <section aria-labelledby="override-list-heading" className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-2">
        <h3 id="override-list-heading" className="font-medium">
          Saved overrides
        </h3>
        {loading && !firstLoad ? <Spinner aria-label="Updating" /> : null}
      </div>
      <InputGroup className="h-9">
        <InputGroupAddon>
          <Search />
        </InputGroupAddon>
        <InputGroupInput
          aria-label="Search overrides"
          placeholder="Search by domain, URL or category"
          value={search}
          onChange={(event) => onSearch(event.target.value)}
        />
        {search && (
          <InputGroupAddon align="inline-end">
            <InputGroupButton size="icon-xs" aria-label="Clear search" onClick={() => onSearch("")}>
              <X />
            </InputGroupButton>
          </InputGroupAddon>
        )}
      </InputGroup>

      {loadError && hasRows ? (
        <ActionNotice
          title="Couldn’t refresh, so this list may be out of date"
          action={<RetryButton onClick={onRetry} />}
        />
      ) : null}

      <ListBody
        rows={rows}
        search={search}
        firstLoad={firstLoad}
        failedEmpty={failedEmpty}
        loadError={loadError}
        onRetry={onRetry}
        confirming={confirming}
        setConfirming={setConfirming}
        onDelete={onDelete}
        deleting={deleting}
      />
    </section>
  );
}

function ListBody({
  rows,
  search,
  firstLoad,
  failedEmpty,
  loadError,
  onRetry,
  confirming,
  setConfirming,
  onDelete,
  deleting,
}: {
  rows: UrlOverrideRow[];
  search: string;
  firstLoad: boolean;
  failedEmpty: boolean;
  loadError: string | null;
  onRetry: () => void;
  confirming: string | null;
  setConfirming: (key: string | null) => void;
  onDelete: (row: UrlOverrideRow) => Promise<void>;
  deleting: boolean;
}) {
  return (
    <>
      {firstLoad ? (
        <p className="flex items-center gap-2 py-4 text-sm text-muted-foreground">
          <Spinner /> Loading overrides…
        </p>
      ) : failedEmpty ? (
        <ActionNotice
          title="Couldn’t load the overrides"
          action={<RetryButton onClick={onRetry} />}
        >
          {loadError}
        </ActionNotice>
      ) : rows.length === 0 ? (
        <p className="py-4 text-sm text-muted-foreground">
          {search ? `No overrides match “${search}”` : "No overrides yet"}
        </p>
      ) : (
        <OverrideRows
          rows={rows}
          confirming={confirming}
          setConfirming={setConfirming}
          onDelete={onDelete}
          deleting={deleting}
        />
      )}
    </>
  );
}

function OverrideRows({
  rows,
  confirming,
  setConfirming,
  onDelete,
  deleting,
}: {
  rows: UrlOverrideRow[];
  confirming: string | null;
  setConfirming: (key: string | null) => void;
  onDelete: (row: UrlOverrideRow) => Promise<void>;
  deleting: boolean;
}) {
  return (
    <>
      {rows.length >= OVERRIDE_LIMIT ? (
        <p className="text-xs text-muted-foreground">
          Showing the first {OVERRIDE_LIMIT}. Search to narrow the list.
        </p>
      ) : null}
      <ul className="flex flex-col divide-y divide-border/50">
        {rows.map((row) => (
          <OverrideRow
            key={rowKey(row)}
            row={row}
            confirming={confirming === rowKey(row)}
            deleting={deleting}
            onAsk={() => setConfirming(rowKey(row))}
            onKeep={() => setConfirming(null)}
            onRemove={async () => {
              await onDelete(row);
              setConfirming(null);
            }}
          />
        ))}
      </ul>
    </>
  );
}

function OverrideRow({
  row,
  confirming,
  deleting,
  onAsk,
  onKeep,
  onRemove,
}: {
  row: UrlOverrideRow;
  confirming: boolean;
  deleting: boolean;
  onAsk: () => void;
  onKeep: () => void;
  onRemove: () => Promise<void>;
}) {
  if (confirming) {
    return (
      <li className="flex flex-wrap items-center gap-x-3 gap-y-2 py-2.5">
        <p className="min-w-0 flex-1 basis-56 text-sm">
          Remove <span className="font-medium break-all">{row.value}</span>?
        </p>
        <Button size="sm" variant="ghost" disabled={deleting} onClick={onKeep}>
          Keep
        </Button>
        <Button size="sm" variant="destructive" disabled={deleting} onClick={() => void onRemove()}>
          {deleting && <Spinner />} Remove
        </Button>
      </li>
    );
  }
  const note = row.note.trim();
  return (
    <li
      title={`Added ${fmtDateTime(row.created_at)}`}
      className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 py-1.5 text-sm sm:grid-cols-[minmax(0,1fr)_9rem_9rem_auto]"
    >
      <span className="truncate font-medium" title={`${KIND_LABEL[row.kind]}: ${row.value}`}>
        {row.value}
      </span>
      <span className="col-start-1 truncate text-muted-foreground sm:col-start-2">
        {row.category_label || humanize(row.category_key)}
      </span>
      <span
        className="col-start-1 truncate text-muted-foreground sm:col-start-3"
        title={note || undefined}
      >
        {note}
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        className="col-start-2 row-start-1 text-muted-foreground sm:col-start-4"
        aria-label={`Remove override for ${row.value}`}
        title="Remove"
        onClick={onAsk}
      >
        <Trash2 />
      </Button>
    </li>
  );
}
