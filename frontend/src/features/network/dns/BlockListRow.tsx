import { useState, type ReactNode } from "react";
import { ExternalLink, Pencil, RefreshCw, Trash2 } from "lucide-react";
import { DropdownMenuItem, DropdownMenuSeparator } from "@vantyr/ui/components/dropdown-menu";
import type { DnsDesiredView, DnsSourceStatus, DnsSubscriptionSource } from "@/api/types";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { Switch } from "@/components/common/SettingsSwitch";
import { RowMenu } from "@/features/network/components/RowMenu";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn } from "@/lib/utils";
import { EditListDialog } from "./BlockListDialogs";
import type { DnsEditor } from "./dnsEditor";
import { listProblem, type useListRefresh } from "./listStatus";

const GRID =
  "grid grid-cols-[minmax(0,1fr)_5rem] items-center gap-x-4 px-5 sm:grid-cols-[minmax(0,1fr)_5rem_5rem_5rem]";

export function BlockListHead({ label }: { label: string }) {
  return (
    <div className={cn(GRID, "py-2 text-xs font-medium text-muted-foreground max-sm:hidden")}>
      <span>{label}</span>
      <span className="text-right">Rules</span>
      <span className="text-right">Updated</span>
    </div>
  );
}

/** One block list: how much it blocks, when it was last updated, and its switch. */
export function BlockListRow({
  title,
  icon,
  source,
  enabled,
  report,
  about,
  desired,
  editor,
  refresh,
  onToggle,
}: {
  title: string;
  icon?: ReactNode;
  /** The saved subscription; a suggested list has none until it is switched on. */
  source?: DnsSubscriptionSource;
  enabled: boolean;
  report: DnsSourceStatus | undefined;
  /** Where a suggested list comes from. */
  about?: { publisher: string; homepage: string; license: string };
  desired: DnsDesiredView | null;
  editor: DnsEditor;
  refresh: ReturnType<typeof useListRefresh>;
  onToggle: (enabled: boolean) => void;
}) {
  const problem = enabled ? listProblem(report) : null;
  return (
    <div className={cn(GRID, "min-h-14 py-2 text-sm")}>
      <div className="flex min-w-0 items-center gap-3">
        {icon}
        <div className="min-w-0">
          <div className="truncate font-medium" title={title}>
            {title}
          </div>
          {problem ? (
            <div className={cn("truncate text-xs", problem.text)} title={problem.detail}>
              {problem.detail}
            </div>
          ) : null}
        </div>
      </div>
      <span className="text-right text-muted-foreground tabular-nums max-sm:hidden">
        {enabled ? report?.rule_count?.toLocaleString() : null}
      </span>
      <span className="text-right text-muted-foreground max-sm:hidden">
        {enabled ? <Updated report={report} /> : null}
      </span>
      <div className="flex items-center justify-end gap-1.5">
        <Switch
          aria-label={title}
          checked={enabled}
          disabled={editor.busy || editor.conflict}
          onCheckedChange={onToggle}
        />
        <BlockListMenu
          title={title}
          source={source}
          about={about}
          desired={desired}
          editor={editor}
          refresh={refresh}
        />
      </div>
    </div>
  );
}

function Updated({ report }: { report: DnsSourceStatus | undefined }) {
  return report?.fetched_at ? <TimeAgo iso={report.fetched_at} /> : <>Not yet</>;
}

function BlockListMenu({
  title,
  source,
  about,
  desired,
  editor,
  refresh,
}: {
  title: string;
  source?: DnsSubscriptionSource;
  about?: { publisher: string; homepage: string; license: string };
  desired: DnsDesiredView | null;
  editor: DnsEditor;
  refresh: ReturnType<typeof useListRefresh>;
}) {
  const [open, setOpen] = useState<"edit" | "remove" | null>(null);
  const close = () => setOpen(null);
  return (
    <>
      <RowMenu name={title}>
        {source ? (
          <>
            <DropdownMenuItem
              disabled={!source.enabled || refresh.pendingId === source.id}
              onClick={() => refresh.refresh(source.id, title)}
            >
              <RefreshCw /> Update now
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => setOpen("edit")}>
              <Pencil /> Edit
            </DropdownMenuItem>
          </>
        ) : null}
        {about ? <AboutItems about={about} /> : null}
        {source ? (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              disabled={editor.busy || editor.conflict}
              onClick={() => setOpen("remove")}
            >
              <Trash2 /> Remove
            </DropdownMenuItem>
          </>
        ) : null}
      </RowMenu>
      {source ? (
        <>
          <EditListDialog
            editor={editor}
            desired={desired}
            source={source}
            open={open === "edit"}
            onOpenChange={(next) => setOpen(next ? "edit" : null)}
          />
          <ConfirmDeleteDialog
            open={open === "remove"}
            pending={editor.busy}
            title={`Remove ${title}?`}
            confirmLabel="Remove"
            onClose={close}
            onConfirm={() =>
              void editor
                .run([{ op: "remove_list", id: source.id }], desired?.config_version ?? 0)
                .then(close)
            }
          />
        </>
      ) : null}
    </>
  );
}

function AboutItems({
  about,
}: {
  about: { publisher: string; homepage: string; license: string };
}) {
  return (
    <>
      <DropdownMenuItem
        render={
          <a href={about.homepage} target="_blank" rel="noreferrer">
            <ExternalLink /> {about.publisher}
          </a>
        }
      />
      <DropdownMenuItem
        render={
          <a href={about.license} target="_blank" rel="noreferrer">
            <ExternalLink /> Licence
          </a>
        }
      />
    </>
  );
}
