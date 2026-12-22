import { useState } from "react";
import { ExternalLink } from "lucide-react";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api";
import type { SettingsVersionPayload } from "@/api/serverVersionStore";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { RefreshButton } from "@/components/common/RefreshButton";
import { Switch } from "@/components/common/SettingsSwitch";
import { cn } from "@/lib/utils";
import { DisclosureRow } from "./components/DisclosureRow";
import { SettingsCardBody, SettingsRow, SettingsSection } from "./components/SettingsLayout";

interface StorageTableItem {
  name: string;
  bytes: number;
}

interface StorageUsage {
  database_bytes: number;
  public_tables_bytes: number;
  other_bytes: number;
  tables: StorageTableItem[];
}

/** One thing the page loads: what it has, what went wrong, and how to ask again. */
interface Loaded<T> {
  data: T | null;
  /** The last failure, kept beside `data` so an old result is never shown as if it were current. */
  error: string | null;
  loading: boolean;
  /** When `data` was last fetched successfully (ms), or 0. */
  updatedAt: number;
  onReload: () => void;
}

interface SystemAboutSettingsProps {
  isAdmin: boolean;
  storage: Loaded<StorageUsage>;
  version: Loaded<SettingsVersionPayload>;
  autoUpdate: Omit<Loaded<{ enabled: boolean }>, "updatedAt"> & {
    onSave: (enabled: boolean) => Promise<void>;
  };
}

function formatBytesAdaptive(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "Unknown";
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[idx]}`;
}

/** "window_events" as "Window events". */
function tableLabel(name: string): string {
  const words = name.replace(/_/g, " ").trim();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

function clock(ms: number): string {
  return new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

function LoadProblem({
  title,
  detail,
  loading,
  onRetry,
}: {
  title: string;
  detail?: string | null;
  loading: boolean;
  onRetry: () => void;
}) {
  return (
    <SettingsCardBody>
      <ActionNotice title={title} action={<RetryButton onClick={onRetry} pending={loading} />}>
        {detail}
      </ActionNotice>
    </SettingsCardBody>
  );
}

function LoadingRow() {
  return (
    <p role="status" className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground">
      <Spinner /> Loading…
    </p>
  );
}

export function SystemAboutSettings({
  isAdmin,
  storage,
  version,
  autoUpdate,
}: SystemAboutSettingsProps) {
  return (
    <>
      <VersionCard isAdmin={isAdmin} version={version} autoUpdate={autoUpdate} />
      <StorageCard storage={storage} />
    </>
  );
}

/** What the version check proves: "Up to date" only from a successful answer that names a latest release. */
function versionStatus(payload: SettingsVersionPayload): { text: string; tone: string } {
  if (payload.server_update_available && payload.latest_server_release) {
    return { text: `${payload.latest_server_release} available`, tone: "text-warning" };
  }
  if (!payload.latest_server_release) {
    return { text: "Latest release unknown", tone: "text-muted-foreground" };
  }
  return { text: "Up to date", tone: "text-success" };
}

function VersionCard({
  isAdmin,
  version,
  autoUpdate,
}: Pick<SystemAboutSettingsProps, "isAdmin" | "version" | "autoUpdate">) {
  const payload = version.data;
  return (
    <SettingsSection
      title="Version"
      action={
        <RefreshButton
          label="Check for updates"
          loading={version.loading}
          onClick={version.onReload}
        />
      }
    >
      {version.error && (
        <LoadProblem
          title={
            payload
              ? `Couldn’t check for updates. Showing the result from ${clock(version.updatedAt)}`
              : "Couldn’t check for updates"
          }
          detail={payload ? null : version.error}
          loading={version.loading}
          onRetry={version.onReload}
        />
      )}
      {payload ? <VersionRows payload={payload} /> : null}
      {!payload && !version.error ? <LoadingRow /> : null}
      <AutoUpdatePolicy isAdmin={isAdmin} autoUpdate={autoUpdate} />
    </SettingsSection>
  );
}

function VersionRows({ payload }: { payload: SettingsVersionPayload }) {
  const status = versionStatus(payload);
  return (
    <>
      <SettingsRow label="Server" layout="switch">
        <div className="flex flex-wrap items-center justify-end gap-x-5 gap-y-1 text-sm">
          <span role="status" className={cn("font-medium", status.tone)}>
            {status.text}
          </span>
          <span className="tabular-nums">{payload.server_version}</span>
        </div>
      </SettingsRow>
      <SettingsRow label="Latest agent" layout="switch">
        <div className="flex flex-wrap items-center justify-end gap-x-5 gap-y-1 text-sm">
          {payload.releases_url ? (
            <a
              href={payload.releases_url}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1 text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
            >
              Releases <ExternalLink aria-hidden="true" className="size-3.5" />
              <span className="sr-only">(opens in a new tab)</span>
            </a>
          ) : null}
          <span className="tabular-nums">{payload.latest_agent_version ?? "Unknown"}</span>
        </div>
      </SettingsRow>
    </>
  );
}

function StorageCard({ storage }: { storage: Loaded<StorageUsage> }) {
  const usage = storage.data;
  return (
    <SettingsSection
      title="Storage"
      action={
        <RefreshButton
          label="Refresh storage"
          loading={storage.loading}
          onClick={storage.onReload}
        />
      }
    >
      {storage.error && (
        <LoadProblem
          title={
            usage
              ? `Couldn’t refresh. Showing the sizes from ${clock(storage.updatedAt)}`
              : "Couldn’t load storage usage"
          }
          detail={usage ? null : storage.error}
          loading={storage.loading}
          onRetry={storage.onReload}
        />
      )}
      {usage ? (
        <>
          <SettingsRow label="Database" layout="switch">
            <span className="text-sm tabular-nums">
              {formatBytesAdaptive(usage.database_bytes)}
            </span>
          </SettingsRow>
          <DisclosureRow label="By table">
            <TableSizes usage={usage} />
          </DisclosureRow>
        </>
      ) : null}
      {!usage && !storage.error ? <LoadingRow /> : null}
    </SettingsSection>
  );
}

/** What fills the database, largest first, with everything outside the app's own tables as one row. */
function TableSizes({ usage }: { usage: StorageUsage }) {
  const rows = [
    ...usage.tables.map(({ name, bytes }) => ({ name, label: tableLabel(name), bytes })),
    { name: "Outside the app’s own tables", label: "System", bytes: usage.other_bytes },
  ]
    .filter((row) => row.bytes > 0)
    .sort((a, b) => b.bytes - a.bytes);
  const largest = rows[0]?.bytes ?? 1;
  return (
    <ul className="divide-y divide-border/50">
      {rows.map((row) => (
        <li
          key={row.name}
          title={row.name}
          className="grid grid-cols-[minmax(0,1fr)_5rem] items-center gap-4 px-5 py-2.5 text-sm sm:grid-cols-[minmax(0,14rem)_minmax(0,1fr)_5rem]"
        >
          <span className="truncate">{row.label}</span>
          <span aria-hidden="true" className="hidden h-1.5 rounded-full bg-muted sm:block">
            <span
              className="block h-full rounded-full bg-primary/70"
              style={{ width: `${Math.max(1, (row.bytes / largest) * 100)}%` }}
            />
          </span>
          <span className="text-right text-muted-foreground tabular-nums">
            {formatBytesAdaptive(row.bytes)}
          </span>
        </li>
      ))}
    </ul>
  );
}

/** The global default for Windows agent auto-updates; the switch shows only what the server confirmed. */
function AutoUpdatePolicy({
  isAdmin,
  autoUpdate,
}: Pick<SystemAboutSettingsProps, "isAdmin" | "autoUpdate">) {
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const enabled = autoUpdate.data?.enabled ?? null;

  const change = async (next: boolean) => {
    setSaving(true);
    setSaveError(null);
    try {
      await autoUpdate.onSave(next);
    } catch (e) {
      setSaveError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      {autoUpdate.error && (
        <LoadProblem
          title={
            autoUpdate.data
              ? "Couldn’t re-check automatic updates, so this may be out of date"
              : "Couldn’t load automatic updates"
          }
          detail={autoUpdate.data ? null : autoUpdate.error}
          loading={autoUpdate.loading}
          onRetry={autoUpdate.onReload}
        />
      )}
      {enabled === null ? null : (
        <SettingsRow
          layout="switch"
          htmlFor="global-auto-update"
          label="Update Windows agents automatically"
          help="A device can override this in its own settings."
        >
          <div className="flex items-center gap-3">
            {saving && <Spinner />}
            <Switch
              id="global-auto-update"
              checked={enabled}
              disabled={!isAdmin || saving}
              onCheckedChange={(checked) => void change(checked)}
              aria-label="Update Windows agents automatically"
            />
          </div>
        </SettingsRow>
      )}
      {saveError && (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertDescription>Not saved. {saveError}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      )}
    </>
  );
}
