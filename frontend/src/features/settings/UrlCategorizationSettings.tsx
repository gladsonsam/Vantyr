import { useState } from "react";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { notify } from "@/app/providers/notifications";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { RefreshButton } from "@/components/common/RefreshButton";
import { Switch } from "@/components/common/SettingsSwitch";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { CategoryManagerModal } from "./CategoryManagerModal";
import { DisclosureRow } from "./components/DisclosureRow";
import { SettingsCardBody, SettingsRow, SettingsSection } from "./components/SettingsLayout";
import { UrlCategorizationJob } from "./components/UrlCategorizationJob";
import { UrlOverridesDialog } from "./components/UrlOverridesDialog";
import { UrlSourceForm } from "./components/UrlSourceForm";
import {
  urlCatJobRunning,
  type UrlCategorization,
  type UrlCategorizationStatus,
} from "./hooks/useUrlCategorization";

const TITLE = "Website categories";

/** Admin only: the server refuses everyone else, so the page leaves this card out for them. */
export function UrlCategorizationSettings({ urlCat }: { urlCat: UrlCategorization }) {
  const { status, initialLoading, loadError } = urlCat;
  const [overridesOpen, setOverridesOpen] = useState(false);
  const [categoriesOpen, setCategoriesOpen] = useState(false);

  // No form until the settings are known: switches that default to "off" would read as the real state,
  // and saving them would overwrite what the server holds.
  if (!status && loadError) {
    return (
      <LoadFailedCard
        message="Couldn’t load website categories"
        detail={loadError}
        onRetry={() => void urlCat.refresh()}
      />
    );
  }

  return (
    <>
      <SettingsSection
        title={TITLE}
        action={
          <RefreshButton
            label="Refresh status"
            onClick={() => void urlCat.refresh()}
            loading={urlCat.refreshing}
          />
        }
      >
        {!status || initialLoading ? (
          <p
            role="status"
            className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground"
          >
            <Spinner /> Loading…
          </p>
        ) : (
          <CategorizationRows
            urlCat={urlCat}
            status={status}
            onOpenOverrides={() => setOverridesOpen(true)}
            onOpenCategories={() => setCategoriesOpen(true)}
          />
        )}
      </SettingsSection>

      <CategoryManagerModal visible={categoriesOpen} onDismiss={() => setCategoriesOpen(false)} />
      <UrlOverridesDialog open={overridesOpen} isAdmin onClose={() => setOverridesOpen(false)} />
    </>
  );
}

function CategorizationRows({
  urlCat,
  status,
  onOpenOverrides,
  onOpenCategories,
}: {
  urlCat: UrlCategorization;
  status: UrlCategorizationStatus;
  onOpenOverrides: () => void;
  onOpenCategories: () => void;
}) {
  const { saving, actionError, loadError } = urlCat;
  const { enabled, auto_update: autoUpdate } = status.settings;

  return (
    <>
      {actionError && (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertDescription>Not changed. {actionError}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      )}
      {loadError && (
        <SettingsCardBody>
          <ActionNotice
            title="Couldn’t refresh, so this may be out of date"
            action={<RetryButton onClick={() => void urlCat.refresh()} />}
          >
            {loadError}
          </ActionNotice>
        </SettingsCardBody>
      )}

      <SwitchRow
        id="urlcat-enabled"
        label="Categorize websites"
        checked={enabled}
        disabled={saving}
        onChange={(checked) => void urlCat.save({ enabled: checked })}
      />
      <SwitchRow
        id="urlcat-auto-update"
        label="Update the lists automatically"
        checked={autoUpdate}
        disabled={saving || !enabled}
        onChange={(checked) => void urlCat.save({ auto_update: checked })}
      />
      <ListsRow urlCat={urlCat} status={status} />
      <SettingsRow label="Categories" layout="switch">
        <Button
          variant="outline"
          size="sm"
          aria-label="Manage categories"
          onClick={onOpenCategories}
        >
          Manage
        </Button>
      </SettingsRow>
      <SettingsRow label="Overrides" layout="switch">
        <Button
          variant="outline"
          size="sm"
          aria-label="Manage overrides"
          disabled={!enabled}
          onClick={onOpenOverrides}
        >
          Manage
        </Button>
      </SettingsRow>
      <DisclosureRow label="List source">
        <SettingsCardBody className="space-y-3">
          <UrlSourceForm
            status={status}
            version={urlCat.version}
            saving={saving}
            onSave={(sourceUrl) => urlCat.save({ source_url: sourceUrl })}
          />
          <ListCredits checksum={status.active_release.sha256} />
        </SettingsCardBody>
      </DisclosureRow>
    </>
  );
}

function SwitchRow({
  id,
  label,
  checked,
  disabled,
  onChange,
}: {
  id: string;
  label: string;
  checked: boolean;
  disabled: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <SettingsRow layout="switch" htmlFor={id} label={label}>
      <Switch
        id={id}
        checked={checked}
        onCheckedChange={onChange}
        disabled={disabled}
        aria-label={label}
      />
    </SettingsRow>
  );
}

const FAILURES: Record<string, string> = {
  category_source_moved: "The lists are no longer at this address. Choose another source.",
  category_source_unreachable: "Couldn’t reach the site the lists come from.",
  category_download_too_large: "The download is too large.",
  category_source_invalid: "The source has to be a public https address.",
  category_archive_rejected: "The downloaded file isn’t a usable list archive.",
  category_download_failed: "The download failed.",
};

/** The server names the reason with a code; anything it has no words for stays as it came. */
const updateFailure = (code: string) => FAILURES[code] ?? `Last update failed: ${code}`;

/** How old and how large the downloaded lists are, and the button that fetches them again. */
function ListsRow({
  urlCat,
  status,
}: {
  urlCat: UrlCategorization;
  status: UrlCategorizationStatus;
}) {
  const { settings, job } = status;
  const running = urlCatJobRunning(status);
  const failure = settings.last_update_error || (job?.state === "error" ? job.message : null);

  const download = async () => {
    if (await urlCat.updateNow()) notify.success("List download started");
  };

  return (
    <>
      <SettingsRow
        label="Lists"
        layout="switch"
        description={
          failure && !running ? (
            <span role="alert" className="break-words text-destructive">
              {updateFailure(failure)}
            </span>
          ) : undefined
        }
      >
        <div className="flex flex-wrap items-center justify-end gap-x-5 gap-y-2 text-sm text-muted-foreground tabular-nums">
          <ListFacts status={status} />
          <Button
            variant="outline"
            size="sm"
            disabled={!settings.enabled || running || urlCat.updatingNow}
            onClick={() => void download()}
          >
            {urlCat.updatingNow && <Spinner />} Download now
          </Button>
        </div>
      </SettingsRow>
      {running && <UrlCategorizationJob status={status} />}
    </>
  );
}

function ListFacts({ status }: { status: UrlCategorizationStatus }) {
  const { settings, active_release: release, counts } = status;
  if (!release.sha256 && !settings.last_update_at) return <span>Not downloaded yet</span>;
  return (
    <>
      <span
        title={`${counts.domains.toLocaleString()} domains, ${counts.urls.toLocaleString()} URLs`}
      >
        {counts.categories.toLocaleString()} categories
      </span>
      {settings.last_update_at ? (
        <span>
          Updated <TimeAgo iso={settings.last_update_at} />
        </span>
      ) : null}
    </>
  );
}

/** The licence asks for attribution; the checksum is for checking a pinned archive. */
function ListCredits({ checksum }: { checksum: string | null | undefined }) {
  return (
    <div className="flex flex-col gap-1 text-xs text-muted-foreground">
      <p>UT1 blacklists by olbat, CC BY-SA 4.0</p>
      {checksum ? <p className="break-all select-all">SHA-256 {checksum}</p> : null}
    </div>
  );
}
