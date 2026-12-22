import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { UserRound } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { get } from "@/api/client";
import { networkQueries } from "@/api/queries/network";
import type { NetworkPerson } from "@/api/types";
import { useSession } from "@/app/providers/useSession";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { PageLoading } from "@/features/network/components/PageLoading";
import { QueryError } from "@/features/network/components/QueryError";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { HouseholdDevices, type HouseholdInventory } from "./HouseholdDevices";
import { AddPersonForm, EditHouseholdForm, EditPersonForm } from "./HouseholdForms";

/** The devices a person is assigned to, by name. */
function deviceNames(inventory: HouseholdInventory, person: NetworkPerson): string {
  const mine = new Set(
    inventory.assignments
      .filter((a) => a.person_id === person.id && a.active)
      .map((a) => a.device_id),
  );
  return inventory.devices
    .filter((device) => mine.has(device.id))
    .map((device) => device.label)
    .join(", ");
}

function PeopleSection({ inventory }: { inventory: HouseholdInventory }) {
  const { persons, household, isAdmin } = inventory;
  const { user } = useSession();
  const linked = useQuery({
    queryKey: ["network", household, "inventory", "people-directory"],
    queryFn: () =>
      get<{ people: { id: string; account_user_id: string | null }[] }>(
        `/network/households/${household}/people`,
      ),
    enabled: isAdmin,
    retry: false,
  });
  const hasAccount = (person: NetworkPerson) =>
    linked.data?.people.some((row) => row.id === person.id && row.account_user_id);
  return (
    <SectionCard
      rows
      title="People"
      count={persons.length || undefined}
      action={isAdmin ? <AddPersonForm household={household} /> : null}
    >
      {persons.length === 0 ? <SectionEmpty>Nobody yet</SectionEmpty> : null}
      {persons.map((person) => {
        const devices = deviceNames(inventory, person);
        return (
          <div key={person.id} className="flex min-h-14 items-center gap-4 px-5 py-2 text-sm">
            <span className="flex w-40 min-w-0 shrink-0 items-center gap-3 font-medium">
              <UserRound className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
              <span className="truncate" title={person.display_name}>
                {person.display_name}
              </span>
            </span>
            <span className="min-w-0 flex-1 truncate text-muted-foreground" title={devices}>
              {devices}
            </span>
            {person.is_default_profile ? (
              <span className="text-muted-foreground">Default</span>
            ) : null}
            {isAdmin && linked.isSuccess && !hasAccount(person) ? (
              <EditPersonForm
                key={`${person.display_name}|${person.is_default_profile}|${person.note}`}
                household={household}
                person={person}
              />
            ) : null}
            {hasAccount(person) && user?.role === "admin" ? (
              <Button variant="ghost" size="sm" nativeButton={false} render={<Link to="/users" />}>
                Manage
              </Button>
            ) : null}
          </div>
        );
      })}
    </SectionCard>
  );
}

/** People and what they use, then every device. Reads for all; writes for admins. */
export function NetworkHouseholdPage() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const persons = useQuery(networkQueries.persons(household.id));
  const devices = useQuery(networkQueries.devices(household.id));
  const assignments = useQuery(networkQueries.assignments(household.id));
  const connections = useQuery(networkQueries.connections(household.id));
  const enrollments = useQuery({ ...networkQueries.enrollments(household.id), enabled: isAdmin });

  const failed = [persons, devices, assignments, connections].find((q) => q.isError);
  if (failed) {
    return (
      <QueryError
        title="People"
        error={failed.error}
        scope="network_admin"
        onRetry={() => void failed.refetch()}
      />
    );
  }
  if (!persons.data || !devices.data || !assignments.data || !connections.data) {
    return <PageLoading />;
  }
  const inventory: HouseholdInventory = {
    household: household.id,
    isAdmin,
    persons: persons.data.persons,
    devices: devices.data.devices,
    assignments: assignments.data.assignments,
    connections: connections.data.connections,
    agents: (enrollments.data?.enrollments ?? []).map((row) => row.agent_id),
  };
  return (
    <div className="space-y-6">
      <SettingsPageHeader
        title={household.name}
        actions={
          isAdmin ? (
            <EditHouseholdForm
              key={`${household.name}|${household.timezone}`}
              household={household}
            />
          ) : null
        }
      />
      <PeopleSection inventory={inventory} />
      <HouseholdDevices inventory={inventory} />
    </div>
  );
}
