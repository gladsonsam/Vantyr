import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CloudDownload } from "lucide-react";
import { api, errorText } from "@/api";
import { settingsKeys, settingsQueries } from "@/api/queries/settings";
import { useServerVersionPayload } from "@/api/serverVersionStore";
import { Button, buttonVariants } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { SectionCard } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import {
  SettingsCardBody,
  SettingsRow,
  SettingsSection,
} from "@/features/settings/components/SettingsLayout";
import { notify } from "@/app/providers/notifications";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { cn } from "@/lib/utils";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import type { OsKind } from "@/components/common/OsBadge";
import {
  agentUpdateState,
  requestAgentUpdate,
  useAgentUpdateRequests,
  type AgentUpdateState,
} from "@/features/agent-update/agentUpdates";
import { useNow } from "@/features/network/lib/useNow";
import {
  autoUpdateChoice,
  versionLabel,
  versionState,
  type AutoUpdateChoice,
  type VersionState,
} from "./updatePolicy";

const VERSION_STATUS: Record<VersionState, { text: string; tone: string }> = {
  available: { text: "Update available", tone: "text-warning" },
  current: { text: "Up to date", tone: "text-success" },
  "latest-unknown": { text: "Latest version unknown", tone: "text-muted-foreground" },
  "installed-unknown": { text: "Not reported yet", tone: "text-muted-foreground" },
};

const UPDATE_STATUS: Partial<Record<AgentUpdateState, string>> = {
  offline: "Turn the device on to update it",
  manual: "Update it on the device",
  updating: "Updating, the device goes offline for a moment",
};

/** Installed version against the latest, and the update itself when there is one. */
export function AgentUpdateCard({
  agentId,
  agentOnline,
  agentVersion,
  os,
  canOperate,
}: {
  agentId: string;
  agentOnline: boolean;
  agentVersion: string | null;
  os: OsKind;
  canOperate: boolean;
}) {
  const payload = useServerVersionPayload();
  const latest = payload?.latest_agent_version ?? null;
  const request = useAgentUpdateRequests()[agentId];
  const now = useNow();
  const update = agentUpdateState({
    version: agentVersion,
    latest,
    online: agentOnline,
    os,
    request,
    now,
  });
  const { text, tone } = VERSION_STATUS[versionState(agentVersion, latest)];
  const start = () => void requestAgentUpdate(agentId, agentVersion);

  return (
    <SettingsSection
      title="Agent version"
      action={
        canOperate ? (
          <UpdateAction
            update={update}
            latest={latest}
            url={payload?.releases_url}
            onStart={start}
          />
        ) : undefined
      }
    >
      {update === "failed" ? (
        <SettingsCardBody>
          <ActionNotice
            title="The update didn’t finish"
            action={canOperate ? <RetryButton onClick={start} /> : undefined}
          >
            {request?.error ?? `Still on ${versionLabel(agentVersion)} after 5 minutes.`}
          </ActionNotice>
        </SettingsCardBody>
      ) : null}
      <SettingsRow label="Installed" layout="switch">
        <span className="flex flex-wrap justify-end gap-x-5 text-sm">
          {update === "failed" ? null : (
            <span role="status" className={cn("font-medium", tone)}>
              {UPDATE_STATUS[update] ?? text}
            </span>
          )}
          <span className="tabular-nums">{versionLabel(agentVersion)}</span>
        </span>
      </SettingsRow>
      {/* Up to date says it already; the latest number only matters when it is another one. */}
      {versionState(agentVersion, latest) === "current" ? null : (
        <SettingsRow label="Latest" layout="switch">
          <span className="text-sm tabular-nums">{versionLabel(latest)}</span>
        </SettingsRow>
      )}
    </SettingsSection>
  );
}

function UpdateAction({
  update,
  latest,
  url,
  onStart,
}: {
  update: AgentUpdateState;
  latest: string | null;
  url: string | undefined;
  onStart: () => void;
}) {
  if (update === "available" || update === "updating") {
    const updating = update === "updating";
    return (
      <Button size="sm" disabled={updating} onClick={onStart}>
        {updating ? <Spinner /> : <CloudDownload />} {updating ? "Updating" : "Update now"}
      </Button>
    );
  }
  if (update === "manual" && url) {
    return (
      <a
        href={url}
        target="_blank"
        rel="noreferrer"
        className={buttonVariants({ variant: "outline", size: "sm" })}
      >
        <CloudDownload /> Get {versionLabel(latest)}
      </a>
    );
  }
  return null;
}

/** Whether this agent installs updates by itself: the global default, or forced on or off here. */
export function AgentAutoUpdateCard({ agentId, isAdmin }: { agentId: string; isAdmin: boolean }) {
  const queryClient = useQueryClient();
  const autoUpdQuery = useQuery(settingsQueries.agentAutoUpdate(agentId));
  const globalEnabled: boolean | null = autoUpdQuery.data?.global.enabled ?? null;
  const override: { enabled: boolean } | null = autoUpdQuery.data?.override ?? null;

  /** `null` drops the override (back to the global default). */
  const save = useMutation({
    mutationFn: (enabled: boolean | null) =>
      enabled === null
        ? api.agentAutoUpdateAgentDelete(agentId)
        : api.agentAutoUpdateAgentPut(agentId, { enabled }),
    onSuccess: (s) => {
      queryClient.setQueryData(settingsKeys.agentAutoUpdate(agentId), s);
      notify.success("Automatic updates saved");
    },
  });

  if (autoUpdQuery.isPending) return null;
  if (!autoUpdQuery.data) {
    return (
      <LoadFailedCard
        message="Couldn’t load automatic updates"
        detail={autoUpdQuery.error ? errorText(autoUpdQuery.error) : undefined}
        onRetry={() => void autoUpdQuery.refetch()}
      />
    );
  }

  const choice = autoUpdateChoice(override);
  const choose = (next: AutoUpdateChoice) => {
    if (!isAdmin || next === choice) return;
    save.mutate(next === "inherit" ? null : next === "on");
  };
  const error = save.error ?? autoUpdQuery.error;
  const disabled = save.isPending || !isAdmin;

  return (
    <SectionCard rows label="Automatic updates">
      <SettingsRow
        label="Update automatically"
        error={error ? errorText(error) : undefined}
        controlClassName="md:items-center md:gap-3"
      >
        {save.isPending && <Spinner />}
        <SegmentToggle
          label="Update automatically"
          className="w-fit"
          value={choice}
          onChange={choose}
          options={[
            { value: "inherit", label: defaultLabel(globalEnabled), disabled },
            { value: "on", label: "On", disabled },
            { value: "off", label: "Off", disabled },
          ]}
        />
      </SettingsRow>
    </SectionCard>
  );
}

function defaultLabel(globalEnabled: boolean | null): string {
  if (globalEnabled === null) return "Default";
  return globalEnabled ? "Default (on)" : "Default (off)";
}
