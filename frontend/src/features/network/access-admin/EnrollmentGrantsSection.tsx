import { useQuery } from "@tanstack/react-query";
import { errorText } from "@/api";
import { networkQueries, useGrantMutations } from "@/api/queries/network";
import { userQueries } from "@/api/queries/users";
import type { NetworkGrantName } from "@/api/types";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { Switch } from "@/components/common/SettingsSwitch";
import { PageLoading } from "@/features/network/components/PageLoading";
import { QueryError } from "@/features/network/components/QueryError";

function accessText(grants: Set<NetworkGrantName>): string {
  if (grants.has("network_admin")) return "Administrator";
  return grants.has("network_events") ? "Can see activity" : "";
}

/** Who can use Network, with a switch for letting someone set up their own devices. */
export function EnrollmentGrantsSection({ household }: { household: string }) {
  const grants = useQuery(networkQueries.grants(household));
  const users = useQuery({ ...userQueries.list(), retry: false });
  const { grant, revoke } = useGrantMutations(household);

  if (grants.isPending) return <PageLoading />;
  if (grants.isError)
    return (
      <QueryError
        title="Who has access"
        error={grants.error}
        scope="network_admin"
        onRetry={() => void grants.refetch()}
      />
    );

  const held = new Map<string, Set<NetworkGrantName>>();
  for (const u of users.data?.users ?? []) held.set(u.id, new Set());
  for (const g of grants.data.grants) {
    const set = held.get(g.user_id) ?? new Set<NetworkGrantName>();
    set.add(g.grant_name);
    held.set(g.user_id, set);
  }
  const name = (id: string) => {
    const u = users.data?.users.find((x) => x.id === id);
    return u ? u.display_name || u.username : id;
  };
  const isBusy = (userId: string) =>
    (grant.isPending && grant.variables?.user_id === userId) ||
    (revoke.isPending && revoke.variables?.userId === userId);
  const setEnroll = (userId: string, on: boolean) => {
    if (on) grant.mutate({ user_id: userId, grant: "network_enroll" });
    else revoke.mutate({ userId, grant: "network_enroll" });
  };
  const error = grant.error ?? revoke.error;

  return (
    <SectionCard rows title="Who has access">
      {error ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
      {held.size === 0 ? (
        <SectionEmpty>No one has access yet</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead className="w-full">Name</TableHead>
              <TableHead>Access</TableHead>
              <TableHead className="text-right">Sets up own devices</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {[...held.entries()].map(([userId, set]) => (
              <TableRow key={userId}>
                <TableCell className="max-w-0 truncate font-medium" title={name(userId)}>
                  {name(userId)}
                </TableCell>
                <TableCell className="whitespace-nowrap text-muted-foreground">
                  {accessText(set)}
                </TableCell>
                <TableCell>
                  <Switch
                    className="ml-auto"
                    aria-label={`${name(userId)} can set up their own devices`}
                    checked={set.has("network_enroll")}
                    disabled={isBusy(userId)}
                    onCheckedChange={(on) => setEnroll(userId, on)}
                  />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </SectionCard>
  );
}
