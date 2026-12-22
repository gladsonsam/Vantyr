import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { UserX, X } from "lucide-react";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { networkQueries } from "@/api/queries/network";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { RowActions, type RowAction } from "@/features/network/components/RowActions";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { ProxyAccessView, ProxyCredentialView } from "@/features/network/runtime/types";
import {
  useRevokeAllForPersonMutation,
  useRevokeCredentialMutation,
} from "@/features/network/runtime/useRuntimeQueries";
import { cn } from "@/lib/utils";
import { IssueCredentialDialog } from "./IssueCredentialDialog";
import { credentialStatus, STATUS_TEXT, type CredentialStatus } from "./proxyAccessLib";

type Filter = "all" | CredentialStatus;
const FILTERS: { value: Filter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "active", label: "Active" },
  { value: "expired", label: "Expired" },
  { value: "revoked", label: "Revoked" },
];

/** "Active, ends in 3d": the state together with the one time that goes with it. */
function CredentialState({
  credential,
  status,
}: {
  credential: ProxyCredentialView;
  status: CredentialStatus;
}) {
  const at = status === "revoked" ? credential.revokedAt : credential.expiresAt;
  return (
    <span className="flex items-baseline gap-3 whitespace-nowrap">
      <span className={cn("font-medium", STATUS_TEXT[status].className)}>
        {STATUS_TEXT[status].label}
      </span>
      {at ? (
        <span className="hidden text-muted-foreground lg:inline">
          {status === "active" ? "ends " : ""}
          <TimeAgo iso={at} />
        </span>
      ) : null}
    </span>
  );
}

/**
 * Proxy sign-ins: how the proxy tells which person is using a device. Not a gateway token, not a setup
 * link, not HTTPS-inspection trust. Revoking one also ends its live sessions.
 */
export function SignInCredentialsCard({
  household,
  access,
  isAdmin,
}: {
  household: string;
  access: ProxyAccessView;
  isAdmin: boolean;
}) {
  const revoke = useRevokeCredentialMutation();
  const revokeAll = useRevokeAllForPersonMutation();
  const devices = useQuery(networkQueries.devices(household));
  const deviceLabel = new Map((devices.data?.devices ?? []).map((d) => [d.id, d.label]));
  const [now] = useState(() => Date.now());
  const [show, setShow] = useState<Filter>("all");

  const credentials = [...access.credentials].sort((a, b) =>
    b.createdAt.localeCompare(a.createdAt),
  );
  const activeOf = (personId: string | null) =>
    credentials.filter((c) => c.personId === personId && credentialStatus(c, now) === "active");
  const shown = credentials.filter((c) => show === "all" || credentialStatus(c, now) === show);

  const actionsFor = (credential: ProxyCredentialView): RowAction[] => {
    const { personId } = credential;
    const person = credential.personLabel ?? "this person";
    const actions: RowAction[] = [
      {
        label: "Revoke",
        icon: <X />,
        confirm: {
          title: `Revoke ${credential.label}?`,
          detail: "It is signed out, but pages already open can finish loading.",
        },
        onSelect: () => revoke.mutateAsync(credential.id).catch(() => undefined),
      },
    ];
    // Matched by person id only: a display name is not an identity.
    if (personId && activeOf(personId).length > 1) {
      actions.push({
        label: `Revoke all for ${person}`,
        icon: <UserX />,
        confirm: { title: `Revoke every sign-in for ${person}?` },
        onSelect: () => revokeAll.mutateAsync(personId).catch(() => undefined),
      });
    }
    return actions;
  };

  return (
    <SectionCard
      rows
      title="Sign-ins"
      action={
        <>
          {credentials.length > 0 ? (
            <SegmentToggle<Filter> label="Show" value={show} onChange={setShow} options={FILTERS} />
          ) : null}
          {isAdmin && access.enrollment.available ? (
            <IssueCredentialDialog household={household} triggerLabel="Add sign-in" />
          ) : null}
        </>
      }
    >
      {access.enrollment.available ? null : (
        <p className="px-5 py-3 text-sm text-muted-foreground">
          {access.enrollment.reason ?? "New sign-ins can’t be added right now."}
        </p>
      )}
      {revoke.isError || revokeAll.isError ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          Couldn’t revoke it. Try again.
        </p>
      ) : null}
      {shown.length === 0 ? (
        <SectionEmpty>No sign-ins</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead className="w-1/2">Name</TableHead>
              <TableHead className="hidden w-1/2 sm:table-cell">Device</TableHead>
              <TableHead>State</TableHead>
              <TableHead className="hidden text-right sm:table-cell">Last used</TableHead>
              {isAdmin ? (
                <TableHead>
                  <span className="sr-only">Actions</span>
                </TableHead>
              ) : null}
            </TableRow>
          </TableHeader>
          <TableBody>
            {shown.map((credential) => {
              const status = credentialStatus(credential, now);
              const device = credential.deviceId
                ? (deviceLabel.get(credential.deviceId) ?? "Unknown device")
                : "Any device";
              return (
                <TableRow key={credential.id}>
                  <TableCell
                    className="max-w-0 truncate font-medium"
                    title={credential.personLabel ?? undefined}
                  >
                    {credential.label}
                  </TableCell>
                  <TableCell className="hidden max-w-0 truncate text-muted-foreground sm:table-cell">
                    {device}
                  </TableCell>
                  <TableCell>
                    <CredentialState credential={credential} status={status} />
                  </TableCell>
                  <TableCell className="hidden text-right whitespace-nowrap text-muted-foreground sm:table-cell">
                    {credential.lastUsedAt ? <TimeAgo iso={credential.lastUsedAt} /> : "Never"}
                  </TableCell>
                  {isAdmin ? (
                    <TableCell className="w-px">
                      {status === "active" ? (
                        <RowActions name={credential.label} actions={actionsFor(credential)} />
                      ) : null}
                    </TableCell>
                  ) : null}
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      )}
    </SectionCard>
  );
}
