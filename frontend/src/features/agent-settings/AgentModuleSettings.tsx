import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api, errorText } from "@/api";
import { moduleQueries } from "@/api/queries/modules";
import type {
  DeviceModuleGrant,
  DeviceModuleId,
  DeviceModuleStatus,
  ModuleStopRequest,
} from "@/api/types";
import { notify } from "@/app/providers/notifications";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionEmpty } from "@/components/common/SectionCard";
import { Switch } from "@/components/common/SettingsSwitch";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { SettingsCardBody, SettingsSection } from "@/features/settings/components/SettingsLayout";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@vantyr/ui/components/alert-dialog";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import {
  MODULE_GROUPS,
  moduleGroup,
  moduleLabel,
  moduleStateKind,
  offReason,
  openStopRequests,
  stopConfirmed,
  stopInFlight,
  stopRequestLabel,
} from "./modulePermissions";

type StopModule = (module: DeviceModuleId, revision: number, commandId?: string) => Promise<void>;

export function AgentModuleSettings({
  agentId,
  canOperate,
}: {
  agentId: string;
  canOperate: boolean;
}) {
  return <ModuleSettings key={agentId} agentId={agentId} canOperate={canOperate} />;
}

/** The device's own module report, and the one thing the dashboard may do with it: turn a module off. */
function useModuleSettings(agentId: string) {
  // Polled every 5 s while the page is visible; a failed poll keeps the last report on screen.
  const statusQuery = useQuery({
    ...moduleQueries.status(agentId),
    refetchInterval: 5000,
    refetchIntervalInBackground: false,
  });
  // A stop failure shows until the next successful report, like the shared error state did.
  const [stopError, setStopError] = useState<{ message: string; reportAt: number } | null>(null);
  const [busy, setBusy] = useState<DeviceModuleId | null>(null);
  const scope = useRef(0);
  useEffect(() => {
    const generation = ++scope.current;
    return () => {
      scope.current = generation + 1;
    };
  }, []);

  const stop: StopModule = async (module, revision, commandId = crypto.randomUUID()) => {
    const generation = scope.current;
    setBusy(module);
    setStopError(null);
    try {
      const request = await api.disableAgentModule(agentId, {
        module,
        expected_revision: revision,
        command_id: commandId,
      });
      if (generation !== scope.current) return;
      const raise = stopConfirmed(request.status) ? notify.success : notify.info;
      raise(moduleLabel(module), stopRequestLabel(request.status));
      await statusQuery.refetch();
    } catch (e) {
      if (generation === scope.current)
        setStopError({ message: errorText(e), reportAt: statusQuery.dataUpdatedAt });
    } finally {
      if (generation === scope.current) setBusy(null);
    }
  };

  return {
    status: statusQuery.data ?? null,
    refreshing: statusQuery.isFetching,
    refresh: () => void statusQuery.refetch(),
    error: currentModuleError(stopError, statusQuery.dataUpdatedAt, statusQuery.error),
    busy,
    stop,
  };
}

function ModuleSettings({ agentId, canOperate }: { agentId: string; canOperate: boolean }) {
  const { status, refreshing, refresh, error, busy, stop } = useModuleSettings(agentId);
  const [confirming, setConfirming] = useState<DeviceModuleGrant | null>(null);

  return (
    <SettingsSection
      title="Modules"
      help="Modules are turned on at the device, in its Vantyr app. From here you can only turn them off."
      action={<RefreshButton onClick={refresh} loading={refreshing} />}
    >
      {error && (
        <SettingsCardBody>
          <ActionNotice title={error} action={<RetryButton onClick={refresh} />} />
        </SettingsCardBody>
      )}
      {!status && !error && (
        <p
          role="status"
          className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground"
        >
          <Spinner /> Loading…
        </p>
      )}
      {status && (
        <ModuleReport
          status={status}
          canOperate={canOperate}
          busy={busy}
          onAsk={setConfirming}
          onStop={stop}
        />
      )}
      <StopDialog
        grant={confirming}
        onClose={() => setConfirming(null)}
        onConfirm={(grant) => void stop(grant.module, grant.revision)}
      />
    </SettingsSection>
  );
}

/** Asked first because it cannot be undone from here. */
function StopDialog({
  grant,
  onClose,
  onConfirm,
}: {
  grant: DeviceModuleGrant | null;
  onClose: () => void;
  onConfirm: (grant: DeviceModuleGrant) => void;
}) {
  return (
    <AlertDialog open={grant !== null} onOpenChange={(open) => !open && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            Turn off {grant ? moduleLabel(grant.module) : "module"}?
          </AlertDialogTitle>
          <AlertDialogDescription>
            It can only be turned on again at the device.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            onClick={() => {
              if (grant) onConfirm(grant);
              onClose();
            }}
          >
            Turn off
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** Said only when the switches below may not be what the device is doing now. */
function StaleReport({ status }: { status: DeviceModuleStatus }) {
  if (status.online && status.authorization_current !== false) return null;
  return (
    <p role="status" className="flex flex-wrap gap-x-4 px-5 py-3 text-sm text-warning">
      <span>
        {status.online
          ? "Waiting for a new report from the device"
          : "Offline, showing the last report"}
      </span>
      {status.reported_at ? (
        <span className="text-muted-foreground">
          <TimeAgo iso={status.reported_at} />
        </span>
      ) : null}
    </p>
  );
}

function ModuleReport({
  status,
  canOperate,
  busy,
  onAsk,
  onStop,
}: {
  status: DeviceModuleStatus;
  canOperate: boolean;
  busy: DeviceModuleId | null;
  onAsk: (grant: DeviceModuleGrant) => void;
  onStop: StopModule;
}) {
  const modules = status.state?.modules ?? null;
  return (
    <>
      {modules ? <StaleReport status={status} /> : null}
      {openStopRequests(status).map((request) => (
        <StopRequestRow
          key={request.command_id}
          request={request}
          canRetry={canOperate && status.online && ["queued", "sent"].includes(request.status)}
          busy={busy}
          onStop={onStop}
        />
      ))}
      {modules ? (
        MODULE_GROUPS.map((group) => (
          <ModuleGroup
            key={group.id}
            label={group.label}
            grants={modules.filter((grant) => moduleGroup(grant.module) === group.id)}
            status={status}
            canOperate={canOperate}
            busy={busy}
            onAsk={onAsk}
          />
        ))
      ) : (
        <SectionEmpty>This device has not reported its modules yet</SectionEmpty>
      )}
    </>
  );
}

function ModuleGroup({
  label,
  grants,
  status,
  canOperate,
  busy,
  onAsk,
}: {
  label: string;
  grants: DeviceModuleGrant[];
  status: DeviceModuleStatus;
  canOperate: boolean;
  busy: DeviceModuleId | null;
  onAsk: (grant: DeviceModuleGrant) => void;
}) {
  if (grants.length === 0) return null;
  return (
    <section className="px-5 py-3">
      <h4 className="pb-1 text-xs font-medium text-muted-foreground">{label}</h4>
      <ul aria-label={`${label} modules`} className="grid gap-x-12 sm:grid-cols-2">
        {grants.map((grant) => (
          <ModuleRow
            key={grant.module}
            grant={grant}
            status={status}
            canOperate={canOperate}
            busy={busy}
            onAsk={onAsk}
          />
        ))}
      </ul>
    </section>
  );
}

function ModuleRow({
  grant,
  status,
  canOperate,
  busy,
  onAsk,
}: {
  grant: DeviceModuleGrant;
  status: DeviceModuleStatus;
  canOperate: boolean;
  busy: DeviceModuleId | null;
  onAsk: (grant: DeviceModuleGrant) => void;
}) {
  const label = moduleLabel(grant.module);
  const kind = moduleStateKind(grant, stopInFlight(status, grant));
  const on = kind === "on" || kind === "stopping";
  return (
    <li className="flex min-h-11 items-center gap-3 text-sm">
      <span
        className={
          kind === "unavailable"
            ? "min-w-0 flex-1 truncate text-muted-foreground"
            : "min-w-0 flex-1 truncate font-medium"
        }
      >
        {label}
      </span>
      {kind === "stopping" ? <span className="text-warning">Turning off</span> : null}
      {busy === grant.module ? <Spinner /> : null}
      {kind === "unavailable" ? (
        <span className="text-muted-foreground">Not supported</span>
      ) : (
        <Switch
          checked={on}
          // Only a module the device reported as on can be changed, and only to off.
          disabled={!canOperate || kind !== "on" || busy !== null}
          title={kind === "off" ? offReason(status, grant.module) : undefined}
          onCheckedChange={() => onAsk(grant)}
          aria-label={label}
        />
      )}
    </li>
  );
}

/** A request the device has not finished: what it is waiting for or why it failed. */
function StopRequestRow({
  request,
  canRetry,
  busy,
  onStop,
}: {
  request: ModuleStopRequest;
  canRetry: boolean;
  busy: DeviceModuleId | null;
  onStop: StopModule;
}) {
  return (
    <div className="flex min-h-12 flex-wrap items-center gap-x-4 gap-y-1 px-5 py-2 text-sm">
      <span className="font-medium">{moduleLabel(request.module)}</span>
      <span className="text-warning">{stopRequestLabel(request.status)}</span>
      {request.error ? (
        <span className="min-w-0 text-muted-foreground">{request.error}</span>
      ) : null}
      {canRetry && (
        <Button
          variant="outline"
          size="sm"
          className="ml-auto"
          aria-label={`Ask again to turn off ${moduleLabel(request.module)}`}
          disabled={busy !== null}
          onClick={() => void onStop(request.module, request.expected_revision, request.command_id)}
        >
          {busy === request.module && <Spinner />} Send again
        </Button>
      )}
    </div>
  );
}

function currentModuleError(
  stopError: { message: string; reportAt: number } | null,
  updatedAt: number,
  queryError: unknown,
) {
  if (stopError && stopError.reportAt >= updatedAt) return stopError.message;
  return queryError ? errorText(queryError) : null;
}
