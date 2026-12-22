import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CircleAlert } from "lucide-react";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Spinner } from "@vantyr/ui/components/spinner";
import { notify } from "@/app/providers/notifications";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { SaveBar } from "@/features/settings/components/SaveBar";
import { SettingsCardBody, SettingsSection } from "@/features/settings/components/SettingsLayout";
import { RecallSettingsFields } from "./RecallSettingsFields";
import { api, errorText } from "@/api";
import { moduleQueries } from "@/api/queries/modules";
import { recallKeys, recallQueries } from "@/api/queries/recall";
import { useServerDraft } from "@/hooks/useServerDraft";
import { deviceCaptureState, sameRecallSettings } from "@/features/recall/lib/captureStatus";
import type {
  AgentRecallSettings as Layers,
  DeviceModuleStatus,
  RecallSettings,
} from "@/api/types";

type Mode = "inherit" | "custom";

/**
 * Per-agent Recall capture override.
 *
 * Two explicit modes rather than per-field override switches, because the server's
 * PUT replaces the whole override row: a field left out means "inherit", so a
 * half-filled patch would silently reset the fields it didn't mention. Choosing
 * "Custom" starts from what the agent is currently running, so switching
 * modes never changes behaviour on its own — only saving does.
 */
export function AgentRecallSettings({
  agentId,
  isAdmin,
  canOperate = true,
}: {
  agentId: string;
  isAdmin: boolean;
  canOperate?: boolean;
}) {
  // Keyed by agent so a draft, message or error never carries over to another device.
  return (
    <AgentRecallForm key={agentId} agentId={agentId} isAdmin={isAdmin} canOperate={canOperate} />
  );
}

function AgentRecallForm({
  agentId,
  isAdmin,
  canOperate,
}: {
  agentId: string;
  isAdmin: boolean;
  canOperate: boolean;
}) {
  const form = useAgentRecallSettingsForm(agentId, isAdmin);
  // The module report is operator-only; viewers never ask. A failed poll just means "unknown".
  const deviceQuery = useQuery({
    ...moduleQueries.status(agentId),
    enabled: canOperate,
    refetchInterval: 10_000,
    refetchIntervalInBackground: false,
    retry: false,
  });

  if (form.loading) {
    return (
      <SettingsSection title="Recording">
        <p
          role="status"
          className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground"
        >
          <Spinner /> Loading…
        </p>
      </SettingsSection>
    );
  }
  if (!form.layers) {
    return (
      <LoadFailedCard
        message="Couldn’t load Recall settings"
        detail={form.error ?? undefined}
        onRetry={form.reload}
      />
    );
  }

  const { layers, mode, draft } = form;
  const effective = layers.effective ?? layers.global;
  const locked = !isAdmin || form.saving;
  return (
    <SettingsSection
      title="Recording"
      action={
        <SegmentToggle
          label="Capture settings"
          value={mode}
          onChange={form.chooseMode}
          options={[
            { value: "inherit", label: "Default", disabled: locked },
            { value: "custom", label: "Custom", disabled: locked },
          ]}
        />
      }
    >
      <DevicePermission
        recording={effective.enabled}
        status={deviceQuery.data ?? null}
        loading={canOperate && deviceQuery.isPending}
        canOperate={canOperate}
      />
      {form.error && (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertDescription>{form.error}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      )}
      <RecallSettingsFields
        value={mode === "custom" ? draft : layers.global}
        defaults={mode === "custom" ? layers.global : undefined}
        onChange={form.edit}
        disabled={locked || mode === "inherit"}
      />
      <SaveBar
        dirty={form.dirty}
        saving={form.saving}
        note={saveNote(mode, form.savedMode)}
        onSave={form.save}
        onDiscard={form.discard}
      />
    </SettingsSection>
  );
}

/** What saving does to the link with the defaults, said only when that is about to change. */
function saveNote(mode: Mode, savedMode: Mode): string | undefined {
  if (mode === savedMode) return undefined;
  return mode === "custom"
    ? "Later changes to the defaults won’t reach this device."
    : "This device’s own values are dropped.";
}

/**
 * A saved "record" is only a request until the device itself allows it, so a device that does not (or
 * has not said) is called out; one that does needs no line.
 */
function DevicePermission({
  recording,
  status,
  loading,
  canOperate,
}: {
  recording: boolean;
  status: DeviceModuleStatus | null;
  loading: boolean;
  canOperate: boolean;
}) {
  const device = deviceCaptureState(recording, status, canOperate);
  if (loading || device.tone !== "warning") return null;
  return (
    <p role="status" className="flex items-start gap-2 px-5 py-3 text-sm text-warning">
      <CircleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
      <span>{device.text}</span>
    </p>
  );
}

function useAgentRecallSettingsForm(agentId: string, isAdmin: boolean) {
  const queryClient = useQueryClient();
  const layersQuery = useQuery(recallQueries.agentSettings(agentId));
  const layers: Layers | null = layersQuery.data ?? null;
  // Every fresh server copy resets the mode and the draft to what the agent is running.
  const [form, setForm] = useServerDraft<Layers, { mode: Mode; draft: RecallSettings | null }>(
    layersQuery.data,
    layersQuery.dataUpdatedAt,
    (res) => ({ mode: res.override ? "custom" : "inherit", draft: res.effective ?? res.global }),
    { mode: "inherit", draft: null },
  );
  const { mode, draft } = form;

  const saveSettings = useMutation({
    mutationFn: async (next: { mode: Mode; draft: RecallSettings }) => {
      if (next.mode === "inherit") {
        await api.agentRecallSettingsDelete(agentId);
        return "Using the default Recall settings";
      }
      await api.agentRecallSettingsPut(agentId, next.draft);
      return "Recall settings saved";
    },
    onSuccess: (message) => {
      notify.success(message);
      void queryClient.invalidateQueries({ queryKey: recallKeys.agentSettings(agentId) });
    },
  });
  const failure = saveSettings.error ?? layersQuery.error;

  // What is saved on the server, to tell what has been changed here.
  const savedMode: Mode = layers?.override ? "custom" : "inherit";
  const savedDraft = layers ? (layers.effective ?? layers.global) : null;
  const dirty =
    Boolean(layers && draft && savedDraft) &&
    (mode !== savedMode || (mode === "custom" && !sameRecallSettings(draft!, savedDraft!)));

  return {
    layers,
    mode,
    draft: draft as RecallSettings,
    savedMode,
    dirty,
    loading: layersQuery.isPending,
    saving: saveSettings.isPending,
    error: failure ? errorText(failure) : null,
    reload: () => void layersQuery.refetch(),
    chooseMode: (next: Mode) => {
      saveSettings.reset();
      setForm((prev) => ({ ...prev, mode: next }));
    },
    edit: (patch: Partial<RecallSettings>) => {
      saveSettings.reset();
      setForm((prev) => ({
        ...prev,
        draft: prev.draft ? { ...prev.draft, ...patch } : prev.draft,
      }));
    },
    discard: () => {
      saveSettings.reset();
      if (layers) setForm({ mode: savedMode, draft: savedDraft });
    },
    save: () => {
      if (!isAdmin || !draft || !dirty) return;
      saveSettings.mutate({ mode, draft });
    },
  };
}
