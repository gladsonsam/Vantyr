import { useState } from "react";
import { KeyRound, LogOut } from "lucide-react";
import { errorText } from "@/api";
import { useEndAllSessions, useEndSession, useOwnSessions } from "@/api/queries/network";
import type { NetworkOwnDevice, NetworkOwnSession, NetworkSetupGrantIssued } from "@/api/types";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { RowActions } from "@/features/network/components/RowActions";
import { RowMenu } from "@/features/network/components/RowMenu";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { DropdownMenuItem } from "@vantyr/ui/components/dropdown-menu";
import { purposeLabel } from "./enrollLib";
import { EnterCodeDialog, NewCodeDialog } from "./SetupCodeDialogs";

function isLive(s: NetworkOwnSession): boolean {
  return !s.ended_at && new Date(s.expires_at).getTime() > Date.now();
}

/** Where you are signed in to the home network, and the ways to sign a device in or out. */
export function SessionsSection({
  household,
  devices,
  onIssued,
}: {
  household: string;
  devices: NetworkOwnDevice[];
  onIssued: (issued: NetworkSetupGrantIssued) => void;
}) {
  const sessions = useOwnSessions(household);
  const endOne = useEndSession(household);
  const endAll = useEndAllSessions(household);
  const [entering, setEntering] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const rows = sessions.data?.sessions ?? [];
  const error = endOne.error ?? endAll.error ?? sessions.error;

  return (
    <SectionCard
      rows
      title="Signed in"
      action={
        <>
          <NewCodeDialog household={household} devices={devices} onIssued={onIssued} />
          <RowMenu name="sign-ins">
            <DropdownMenuItem onClick={() => setEntering(true)}>
              <KeyRound /> Enter a code
            </DropdownMenuItem>
            <DropdownMenuItem
              variant="destructive"
              disabled={!rows.some(isLive) || endAll.isPending}
              onClick={() => setConfirming(true)}
            >
              <LogOut /> Sign out everywhere
            </DropdownMenuItem>
          </RowMenu>
        </>
      }
    >
      {error ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
      {sessions.isSuccess && rows.length === 0 ? (
        <SectionEmpty>No device is signed in</SectionEmpty>
      ) : null}
      {rows.map((session) => (
        <SessionRow
          key={session.id}
          session={session}
          device={devices.find((d) => d.id === session.device_id)?.label ?? "Removed device"}
          onEnd={() => endOne.mutateAsync(session.id).catch(() => undefined)}
        />
      ))}
      <EnterCodeDialog
        household={household}
        devices={devices}
        open={entering}
        onOpenChange={setEntering}
      />
      <ConfirmDeleteDialog
        open={confirming}
        pending={endAll.isPending}
        title="Sign out every device?"
        confirmLabel="Sign out"
        onClose={() => setConfirming(false)}
        onConfirm={() => endAll.mutate(undefined, { onSettled: () => setConfirming(false) })}
      >
        You stay signed in to Vantyr here.
      </ConfirmDeleteDialog>
    </SectionCard>
  );
}

function SessionRow({
  session,
  device,
  onEnd,
}: {
  session: NetworkOwnSession;
  device: string;
  onEnd: () => Promise<unknown>;
}) {
  const live = isLive(session);
  return (
    <div className="flex min-h-13 items-center gap-4 px-5 py-2 text-sm">
      <span
        className="min-w-0 flex-1 truncate font-medium"
        title={session.person_display_name || undefined}
      >
        {device}
      </span>
      <span className="text-muted-foreground max-sm:hidden">{purposeLabel(session.purpose)}</span>
      <span className={live ? "text-success" : "text-muted-foreground"}>
        {live ? "Ends " : "Ended "}
        <TimeAgo iso={session.ended_at ?? session.expires_at} />
      </span>
      <span className="flex w-8 justify-end">
        {live ? (
          <RowActions
            name={device}
            actions={[
              {
                label: "Sign out",
                icon: <LogOut />,
                confirm: { title: `Sign out ${device}?` },
                onSelect: onEnd,
              },
            ]}
          />
        ) : null}
      </span>
    </div>
  );
}
