import { useState } from "react";
import { KeyRound, Plus } from "lucide-react";
import { Avatar, AvatarFallback } from "@vantyr/ui/components/avatar";
import { Button } from "@vantyr/ui/components/button";
import { Skeleton } from "@vantyr/ui/components/skeleton";
import { errorText } from "@/api/client";
import { dashboardRoleLabel, type DashboardRole, type DashboardUser } from "@/api/types";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SearchInput } from "@/components/common/SearchInput";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { Switch } from "@/components/common/SettingsSwitch";
import { EditPersonForm } from "@/features/network/household/HouseholdForms";
import { cn } from "@/lib/utils";
import { DashboardUserAvatar } from "./DashboardUserAvatar";
import { AddPersonDialog, EnableSigninDialog } from "./PersonDialogs";
import { ErrorBanner } from "./UserDialogParts";
import { UsersDirectory, type UsersDirectoryProps } from "./UsersDirectory";
import { ManageMenu } from "./UsersList";
import { usePeopleDirectory, type Person } from "./usePeopleDirectory";

function initials(name: string) {
  return name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((word) => word[0]?.toUpperCase())
    .join("");
}

/** Family profiles and optional sign-in are presented as a single member list. */
export function PeopleDirectory(props: UsersDirectoryProps) {
  const directory = usePeopleDirectory(props.users, props.onReload);
  const { home, query, bootstrap } = directory;

  if (directory.needsSetup) {
    return bootstrap.isError ? (
      <LoadFailedCard
        message="Couldn’t prepare your people"
        detail={errorText(bootstrap.error)}
        onRetry={() => bootstrap.mutate()}
      />
    ) : (
      <Skeleton aria-label="Preparing your people" className="h-48 w-full rounded-xl" />
    );
  }
  if (!home) return <UsersDirectory {...props} />;
  if (query.isPending) {
    return <Skeleton aria-label="Loading people" className="h-48 w-full rounded-xl" />;
  }
  if (!query.data) {
    return (
      <LoadFailedCard
        message="Couldn’t load people"
        detail={errorText(query.error)}
        onRetry={() => void query.refetch()}
      />
    );
  }
  return <PeopleCard directory={directory} props={props} />;
}

function PeopleCard({
  directory,
  props,
}: {
  directory: ReturnType<typeof usePeopleDirectory>;
  props: UsersDirectoryProps;
}) {
  const { people, query, sync, signin, reconcile, add, directoryConnected } = directory;
  const [search, setSearch] = useState("");
  const [addOpen, setAddOpen] = useState(false);
  const [setup, setSetup] = useState<Person | null>(null);
  const needle = search.trim().toLocaleLowerCase();
  const matches = people.filter((person) =>
    `${person.display_name} ${person.username ?? ""}`.toLocaleLowerCase().includes(needle),
  );
  // The sign-in dialog shows its own failure.
  const error = query.error ?? sync.error ?? (setup ? null : signin.error) ?? reconcile.error;
  const retry = () => {
    signin.reset();
    if (directoryConnected) sync.mutate();
    else void directory.refresh();
  };

  return (
    <>
      <SectionCard rows label="People">
        <div className="flex items-center gap-2 px-5 py-3">
          <SearchInput label="Search people" query={search} onChange={setSearch} />
          <RefreshButton
            className="ml-auto"
            label={directoryConnected ? "Sync Authentik" : "Refresh"}
            loading={sync.isPending || query.isFetching}
            onClick={retry}
          />
          <Button
            className="h-9"
            onClick={() => {
              add.reset();
              setAddOpen(true);
            }}
          >
            <Plus /> Add person
          </Button>
        </div>
        {error ? (
          <div className="px-5 py-3">
            <ErrorBanner message={errorText(error)} onRetry={retry} retrying={sync.isPending} />
          </div>
        ) : null}
        {matches.length === 0 ? (
          <SectionEmpty>
            {needle ? `Nobody matches “${search.trim()}”` : "No people yet"}
          </SectionEmpty>
        ) : (
          <PeopleRows
            matches={matches}
            props={props}
            home={directory.home}
            signin={signin}
            onSetup={setSetup}
          />
        )}
      </SectionCard>
      <AddPersonDialog open={addOpen} onClose={() => setAddOpen(false)} add={add} />
      <EnableSigninDialog person={setup} onClose={() => setSetup(null)} signin={signin} />
    </>
  );
}

const ROW_GRID =
  "grid grid-cols-[minmax(0,1fr)_auto_6rem] items-center gap-x-6 px-5 sm:grid-cols-[minmax(0,1.6fr)_minmax(0,1fr)_5.5rem_6rem]";

function PeopleRows({
  matches,
  props,
  home,
  signin,
  onSetup,
}: {
  matches: Person[];
  props: UsersDirectoryProps;
  home: string;
  signin: ReturnType<typeof usePeopleDirectory>["signin"];
  onSetup: (person: Person) => void;
}) {
  return (
    <div>
      <div
        aria-hidden
        className={cn(
          ROW_GRID,
          "border-b border-border/50 py-2 text-xs font-medium text-muted-foreground",
        )}
      >
        <span>Name</span>
        <span className="max-sm:hidden">Role</span>
        <span>Can sign in</span>
      </div>
      <ul aria-label="People" className="divide-y divide-border/50">
        {matches.map((person) => (
          <PersonRow
            key={person.id}
            person={person}
            account={props.users?.find((user) => user.id === person.account_user_id)}
            busy={signin.isPending}
            onSignin={(enabled) => {
              signin.reset();
              if (enabled && !person.account_user_id) onSetup(person);
              else signin.mutate({ person, enabled });
            }}
            props={props}
            home={home}
          />
        ))}
      </ul>
    </div>
  );
}

/** Why the sign-in switch can't be changed, or null when it can. */
function signinBlock(person: Person): string | null {
  if (person.role === "admin") return "Admins can always sign in";
  if (person.directory_active === false && !person.can_sign_in)
    return "Enable this account in Authentik first";
  return null;
}

function PersonRow({
  person,
  account,
  busy,
  onSignin,
  props,
  home,
}: {
  person: Person;
  account: DashboardUser | undefined;
  busy: boolean;
  onSignin: (enabled: boolean) => void;
  props: UsersDirectoryProps;
  home: string;
}) {
  const block = signinBlock(person);
  return (
    <li className={cn(ROW_GRID, "py-2.5 text-sm transition-colors hover:bg-muted/40")}>
      <div className="flex min-w-0 items-center gap-3">
        <PersonAvatar person={person} account={account} />
        <span className="truncate font-medium" title={person.display_name}>
          {person.display_name}
        </span>
        {person.sign_in_method === "sso" && (
          <KeyRound
            className="size-3.5 shrink-0 text-muted-foreground"
            role="img"
            aria-label="Signs in with SSO"
          />
        )}
      </div>
      <PersonRole person={person} />
      <span title={block ?? undefined} className="flex">
        <Switch
          aria-label={`Allow ${person.display_name} to sign in`}
          checked={person.can_sign_in}
          disabled={busy || block !== null}
          onCheckedChange={onSignin}
        />
      </span>
      <div className="flex justify-end">
        {account ? (
          <ManageMenu
            user={account}
            allUsers={props.users ?? []}
            meId={props.meId}
            actions={props.actions}
            allowDelete={false}
          />
        ) : (
          <EditPersonForm household={home} person={person} />
        )}
      </div>
    </li>
  );
}

function PersonAvatar({ person, account }: { person: Person; account: DashboardUser | undefined }) {
  if (account) {
    return (
      <DashboardUserAvatar
        username={account.username}
        displayName={person.display_name}
        displayIcon={account.display_icon}
        size={32}
      />
    );
  }
  return (
    <Avatar>
      <AvatarFallback>{initials(person.display_name)}</AvatarFallback>
    </Avatar>
  );
}

function PersonRole({ person }: { person: Person }) {
  if (person.directory_active === false) {
    return <span className="truncate text-warning max-sm:hidden">Disabled in Authentik</span>;
  }
  return (
    <span className="truncate text-muted-foreground max-sm:hidden">
      {person.role ? dashboardRoleLabel(person.role as DashboardRole) : null}
    </span>
  );
}
