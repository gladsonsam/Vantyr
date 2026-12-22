import { useState } from "react";
import { UserX } from "lucide-react";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { HoldAction } from "@/features/network/gateways/HoldAction";
import { IssueCredentialDialog } from "@/features/network/proxy/IssueCredentialDialog";
import {
  credentialsForDevice,
  credentialStatus,
  STATUS_TEXT,
} from "@/features/network/proxy/proxyAccessLib";
import {
  useProxyAccessQuery,
  useRevokeCredentialMutation,
} from "@/features/network/runtime/useRuntimeQueries";
import { cn } from "@/lib/utils";
import { useDevice } from "../../deviceContext";

function CredentialRow({
  isAdmin,
  credential,
}: {
  isAdmin: boolean;
  credential: ReturnType<typeof credentialsForDevice>[number];
}) {
  const revoke = useRevokeCredentialMutation();
  const [now] = useState(() => Date.now());
  const status = credentialStatus(credential, now);
  return (
    <div className="flex items-center gap-4 px-5 py-3">
      <div className="min-w-0 flex-1">
        <div className="truncate text-sm font-medium">
          {credential.personLabel ?? credential.label}
        </div>
        <div className="truncate text-sm text-muted-foreground">
          {credential.lastUsedAt ? (
            <>
              Last used <TimeAgo iso={credential.lastUsedAt} />
            </>
          ) : (
            "Never used"
          )}
        </div>
      </div>
      {status !== "active" ? (
        <span className={cn("text-sm", STATUS_TEXT[status].className)}>
          {STATUS_TEXT[status].label}
        </span>
      ) : isAdmin ? (
        <HoldAction
          icon={<UserX className="size-4" />}
          ariaLabel={`Hold to revoke ${credential.label}`}
          doneLabel="Revoked"
          disabled={revoke.isPending}
          onHold={() => revoke.mutate(credential.id)}
        >
          Hold to revoke
        </HoldAction>
      ) : null}
    </div>
  );
}

/**
 * How the proxy can tell who signs in on this device: the credentials issued for it and who is
 * signed in now.
 */
export function SignInCard({ label }: { label: string }) {
  const access = useNetworkAccess();
  const household = access.state === "ready" ? access.household.id : null;
  // The admin check needs a household, so it only runs once one is known.
  return household ? (
    <SignInWithAdmin household={household} label={label} />
  ) : (
    <SignInBody household={null} isAdmin={false} label={label} />
  );
}

function SignInWithAdmin({ household, label }: { household: string; label: string }) {
  const isAdmin = useNetworkAdmin(household);
  return <SignInBody household={household} isAdmin={isAdmin} label={label} />;
}

function SignInBody({
  household,
  isAdmin,
  label,
}: {
  household: string | null;
  isAdmin: boolean;
  label: string;
}) {
  const device = useDevice();
  const query = useProxyAccessQuery();
  if (query.isPending) return null;
  if (query.isError)
    return (
      <LoadFailedCard message="Couldn’t load proxy sign-in" onRetry={() => void query.refetch()} />
    );
  if (query.data.state === "unavailable") return null;
  const view = query.data.data;
  const mine = credentialsForDevice(view.credentials, device.deviceId ?? null, label);
  const ids = new Set(mine.map((c) => c.id));
  const sessions = view.sessions.filter(
    (s) => !s.revoked && (s.deviceId === device.deviceId || ids.has(s.credentialId)),
  );
  return (
    <SectionCard
      rows
      title="Proxy sign-in"
      help="Shows whose sign-in was used, not who is at the device. Revoking one also signs it out."
      action={
        isAdmin && household && device.deviceId && view.enrollment.available ? (
          <IssueCredentialDialog
            household={household}
            fixedDeviceId={device.deviceId}
            triggerLabel="Add sign-in"
            variant="outline"
          />
        ) : null
      }
    >
      {sessions.map((s) => (
        <div key={s.id} className="flex items-center justify-between gap-4 px-5 py-3 text-sm">
          <span className="min-w-0 truncate font-medium text-success">
            {s.personLabel} is signed in
          </span>
          <span className="shrink-0 text-muted-foreground">
            <TimeAgo iso={s.lastActiveAt} />
          </span>
        </div>
      ))}
      {mine.map((credential) => (
        <CredentialRow key={credential.id} isAdmin={isAdmin} credential={credential} />
      ))}
      {mine.length === 0 && sessions.length === 0 ? <SectionEmpty>No sign-ins</SectionEmpty> : null}
    </SectionCard>
  );
}
