import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { useCallback, useRef, useState, type RefObject } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { authQueries } from "@/api/queries/auth";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { SectionCard } from "@/components/common/SectionCard";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { disableCodeSchema, enrollCodeSchema, type TwoFactorCodeValues } from "./twoFactorSchemas";
import { TwoFactorCodeForm } from "./TwoFactorCodeForm";

interface SetupSecret {
  secret: string;
  otpauth_uri: string;
}

/** Which action failed, so its message lands next to the control the person just used. */
interface ActionError {
  source: "setup" | "enable" | "disable";
  message: string;
}

/** Moves keyboard focus to an element the moment it appears (stable callback, runs once on mount). */
function useFocusOnMount() {
  return useCallback((element: HTMLElement | null) => element?.focus(), []);
}

function RecoveryCodes({ codes, onDone }: { codes: string[]; onDone: () => void }) {
  const focusOnMount = useFocusOnMount();
  return (
    <section
      ref={focusOnMount}
      tabIndex={-1}
      aria-labelledby="twofa-recovery-title"
      className="flex flex-col gap-3 px-5 py-4 outline-none focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
    >
      <div>
        <h4 id="twofa-recovery-title" className="text-sm font-semibold">
          Save your recovery codes
        </h4>
        <p className="text-sm text-warning">
          Each signs you in once without your authenticator. They are shown only now.
        </p>
      </div>
      <ul className="grid grid-cols-1 gap-1.5 text-sm select-all min-[400px]:grid-cols-2">
        {codes.map((code) => (
          <li key={code}>{code}</li>
        ))}
      </ul>
      <div className="flex flex-wrap items-center gap-2">
        <CopyTextButton text={codes.join("\n")} label="Copy codes" />
        <Button variant="ghost" size="sm" className="pointer-coarse:h-9" onClick={onDone}>
          I’ve saved them
        </Button>
      </div>
    </section>
  );
}

function SetupSteps({
  setup,
  busy,
  error,
  onEnable,
  onCancel,
}: {
  setup: SetupSecret;
  busy: boolean;
  error: string | null;
  onEnable: (values: TwoFactorCodeValues) => void;
  onCancel: () => void;
}) {
  const focusOnMount = useFocusOnMount();
  return (
    <ol className="flex list-decimal flex-col gap-5 py-4 pr-5 pl-9 marker:text-muted-foreground">
      <li className="pl-1">
        <div className="flex flex-col gap-3">
          <p ref={focusOnMount} tabIndex={-1} className="text-sm font-medium outline-none">
            Add this key to your authenticator app
          </p>
          <p className="text-base break-all select-all">{setup.secret}</p>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            <CopyTextButton text={setup.secret} label="Copy key" />
            <a
              href={setup.otpauth_uri}
              className="text-sm text-primary underline-offset-4 hover:underline"
            >
              Open in authenticator app
            </a>
          </div>
        </div>
      </li>
      <li className="pl-1">
        <div className="flex flex-col gap-4">
          <TwoFactorCodeForm
            schema={enrollCodeSchema}
            id="twofa-enroll-code"
            label="Enter the 6-digit code to confirm"
            submitLabel="Turn on"
            busy={busy}
            error={error}
            onSubmit={onEnable}
            extraAction={
              <Button
                variant="ghost"
                className="pointer-coarse:h-10"
                disabled={busy}
                onClick={onCancel}
              >
                Cancel
              </Button>
            }
          />
        </div>
      </li>
    </ol>
  );
}

/** The setup, enable and disable actions with their state; `statusRef` is where focus goes when a form disappears. */
function useTwoFactorFlow(statusRef: RefObject<HTMLDivElement | null>) {
  const queryClient = useQueryClient();
  const [actionError, setActionError] = useState<ActionError | null>(null);
  const [setup, setSetup] = useState<SetupSecret | null>(null);
  const [recoveryCodes, setRecoveryCodes] = useState<string[] | null>(null);

  const setEnabled = (next: boolean) =>
    queryClient.setQueryData(authQueries.twofaStatus().queryKey, (s) => ({
      pending: false,
      ...s,
      enabled: next,
    }));
  const fail = (source: ActionError["source"]) => (e: unknown) =>
    setActionError({ source, message: errorText(e) });

  const setupMutation = useMutation({
    mutationFn: () => api.twofaSetup(),
    onSuccess: (s) => {
      setSetup(s);
      return queryClient.invalidateQueries({ queryKey: authQueries.twofaStatus().queryKey });
    },
    onError: fail("setup"),
  });

  const enableMutation = useMutation({
    mutationFn: (code: string) => api.twofaEnable(code),
    onSuccess: (r) => {
      setEnabled(true);
      setSetup(null);
      setRecoveryCodes(r.recovery_codes);
    },
    onError: fail("enable"),
  });

  const disableMutation = useMutation({
    mutationFn: (code: string) => api.twofaDisable(code),
    onSuccess: () => {
      setEnabled(false);
      setRecoveryCodes(null);
      // The code box is gone; keep keyboard users on the new status.
      statusRef.current?.focus();
    },
    onError: fail("disable"),
  });

  const busy = setupMutation.isPending || enableMutation.isPending || disableMutation.isPending;
  const setupError = actionError?.source === "setup" ? actionError.message : null;
  const errorFor = (source: ActionError["source"]) =>
    actionError?.source === source ? actionError.message : null;

  const startSetup = () => {
    setActionError(null);
    setRecoveryCodes(null);
    setupMutation.mutate();
  };
  const enable = ({ code }: TwoFactorCodeValues) => {
    setActionError(null);
    enableMutation.mutate(code);
  };
  const disable = ({ code }: TwoFactorCodeValues) => {
    setActionError(null);
    disableMutation.mutate(code);
  };
  const cancelSetup = () => {
    setActionError(null);
    setSetup(null);
    statusRef.current?.focus();
  };
  const dismissRecoveryCodes = () => {
    setRecoveryCodes(null);
    statusRef.current?.focus();
  };

  return {
    setup,
    recoveryCodes,
    busy,
    setupError,
    errorFor,
    startSetup,
    enable,
    disable,
    cancelSetup,
    dismissRecoveryCodes,
  };
}

type TwoFactorFlow = ReturnType<typeof useTwoFactorFlow>;

/** The code that turns two-factor off: asked for only after "Turn off", so it is never typed by habit. */
function DisableForm({ flow, onCancel }: { flow: TwoFactorFlow; onCancel: () => void }) {
  const focusOnMount = useFocusOnMount();
  return (
    <div ref={focusOnMount} tabIndex={-1} className="flex flex-col gap-4 px-5 py-4 outline-none">
      <TwoFactorCodeForm
        schema={disableCodeSchema}
        id="twofa-disable-code"
        label="Authenticator or recovery code"
        submitLabel="Turn off"
        submitVariant="destructive"
        codeKind="text"
        busy={flow.busy}
        error={flow.errorFor("disable")}
        onSubmit={flow.disable}
        extraAction={
          <Button
            variant="ghost"
            className="pointer-coarse:h-10"
            disabled={flow.busy}
            onClick={onCancel}
          >
            Cancel
          </Button>
        }
      />
    </div>
  );
}

function TwoFactorRows({
  enabled,
  flow,
  statusRef,
}: {
  enabled: boolean;
  flow: TwoFactorFlow;
  statusRef: RefObject<HTMLDivElement | null>;
}) {
  const [disabling, setDisabling] = useState(false);
  const startSetup = () => {
    setDisabling(false);
    flow.startSetup();
  };
  const closeDisable = () => {
    setDisabling(false);
    statusRef.current?.focus();
  };
  return (
    <>
      <div
        ref={statusRef}
        tabIndex={-1}
        className="outline-none focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
      >
        <SettingsRow label="Two-factor sign-in" layout="switch" error={flow.setupError}>
          <div className="flex items-center gap-5 text-sm">
            <span
              role="status"
              className={enabled ? "font-medium text-success" : "text-muted-foreground"}
            >
              {enabled ? "On" : "Off"}
            </span>
            {enabled && !disabling ? (
              <Button variant="outline" size="sm" onClick={() => setDisabling(true)}>
                Turn off
              </Button>
            ) : null}
            {!enabled && !flow.setup ? (
              <Button size="sm" disabled={flow.busy} onClick={startSetup}>
                {flow.busy && <Spinner />} Set up
              </Button>
            ) : null}
          </div>
        </SettingsRow>
      </div>
      {flow.recoveryCodes ? (
        <RecoveryCodes codes={flow.recoveryCodes} onDone={flow.dismissRecoveryCodes} />
      ) : null}
      {enabled && disabling ? <DisableForm flow={flow} onCancel={closeDisable} /> : null}
      {!enabled && flow.setup ? (
        <SetupSteps
          setup={flow.setup}
          busy={flow.busy}
          error={flow.errorFor("enable")}
          onEnable={flow.enable}
          onCancel={flow.cancelSetup}
        />
      ) : null}
    </>
  );
}

/** Your own sign-in's second step. */
export function TwoFactorSettings() {
  const statusQuery = useQuery(authQueries.twofaStatus());
  const statusRef = useRef<HTMLDivElement>(null);
  const flow = useTwoFactorFlow(statusRef);
  const status = statusQuery.data;

  return (
    <SectionCard rows label="Two-factor sign-in">
      {statusQuery.isError ? (
        <div className="px-5 py-4">
          {/* Without a known status "Off" could be false, and offering setup could replace a working one. */}
          <ActionNotice
            title={
              status
                ? "Couldn’t refresh your two-factor status, so this may be out of date"
                : "Couldn’t load your two-factor status"
            }
            action={
              <RetryButton
                onClick={() => void statusQuery.refetch()}
                pending={statusQuery.isFetching}
              />
            }
          >
            {errorText(statusQuery.error)}
          </ActionNotice>
        </div>
      ) : null}
      {status ? <TwoFactorRows enabled={status.enabled} flow={flow} statusRef={statusRef} /> : null}
      {!status && !statusQuery.isError ? (
        <SettingsRow label="Two-factor sign-in" layout="switch">
          <Spinner aria-label="Loading" />
        </SettingsRow>
      ) : null}
    </SectionCard>
  );
}
