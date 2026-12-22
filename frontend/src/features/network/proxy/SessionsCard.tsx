import { useQuery } from "@tanstack/react-query";
import { PowerOff } from "lucide-react";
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
import { RowActions } from "@/features/network/components/RowActions";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { ProxyAccessView } from "@/features/network/runtime/types";
import { useEndProxySessionMutation } from "@/features/network/runtime/useRuntimeQueries";

/** Whose sign-in is being used on which device now. Not proof of who is holding it. */
export function SessionsCard({
  household,
  access,
  isAdmin,
}: {
  household: string;
  access: ProxyAccessView;
  isAdmin: boolean;
}) {
  const end = useEndProxySessionMutation();
  const devices = useQuery(networkQueries.devices(household));
  const deviceLabel = new Map((devices.data?.devices ?? []).map((d) => [d.id, d.label]));
  const sessions = access.sessions.filter((s) => !s.revoked);

  return (
    <SectionCard rows title="Signed in now">
      {end.isError ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          Couldn’t sign them out. Try again.
        </p>
      ) : null}
      {sessions.length === 0 ? (
        <SectionEmpty>Nobody is signed in</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead>Person</TableHead>
              <TableHead className="w-full">Device</TableHead>
              <TableHead className="hidden text-right sm:table-cell">Signed in</TableHead>
              <TableHead className="text-right">Last active</TableHead>
              {isAdmin ? (
                <TableHead>
                  <span className="sr-only">Actions</span>
                </TableHead>
              ) : null}
            </TableRow>
          </TableHeader>
          <TableBody>
            {sessions.map((session) => (
              <TableRow key={session.id}>
                <TableCell className="font-medium whitespace-nowrap">
                  {session.personLabel}
                </TableCell>
                <TableCell className="max-w-0 truncate text-muted-foreground">
                  {deviceLabel.get(session.deviceId) ?? "Unknown device"}
                </TableCell>
                <TableCell className="hidden text-right whitespace-nowrap text-muted-foreground sm:table-cell">
                  <TimeAgo iso={session.startedAt} />
                </TableCell>
                <TableCell className="text-right whitespace-nowrap text-muted-foreground">
                  <TimeAgo iso={session.lastActiveAt} />
                </TableCell>
                {isAdmin ? (
                  <TableCell className="w-px">
                    <RowActions
                      name={`${session.personLabel}’s sign-in`}
                      actions={[
                        {
                          label: "Sign out",
                          icon: <PowerOff />,
                          disabled: end.isPending,
                          confirm: { title: `Sign ${session.personLabel} out?` },
                          onSelect: () => end.mutateAsync(session.id).catch(() => undefined),
                        },
                      ]}
                    />
                  </TableCell>
                ) : null}
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </SectionCard>
  );
}
