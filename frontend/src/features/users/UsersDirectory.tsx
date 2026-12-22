import { useState } from "react";
import { Plus, Users } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Skeleton } from "@vantyr/ui/components/skeleton";
import type { DashboardUser } from "@/api/types";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SearchInput } from "@/components/common/SearchInput";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { filterUsers } from "./userDirectory";
import { ErrorBanner } from "./UserDialogParts";
import { UsersList, type UserActions } from "./UsersList";

export interface UsersDirectoryProps {
  /** The last list the server sent; undefined until the first load succeeds. */
  users: DashboardUser[] | undefined;
  fetching: boolean;
  /** Why the last load failed. With `users` set, the list on screen is the older one. */
  loadError: string | null;
  meId: string | null;
  onReload: () => void;
  onCreate: () => void;
  actions: UserActions;
}

/** The accounts in one card: search, refresh and create in its first row, then a row each. */
export function UsersDirectory({
  users,
  fetching,
  loadError,
  meId,
  onReload,
  onCreate,
  actions,
}: UsersDirectoryProps) {
  const [query, setQuery] = useState("");
  const create = (
    <Button className="h-9" data-create-user onClick={onCreate}>
      <Plus /> Create user
    </Button>
  );

  if (!users) {
    return loadError ? (
      <LoadFailedCard message="Couldn’t load users" detail={loadError} onRetry={onReload} />
    ) : (
      <Skeleton aria-label="Loading users" className="h-48 w-full rounded-xl" />
    );
  }
  if (users.length === 0) {
    return <EmptyState title="No users yet" icon={<Users />} iconVariant="icon" action={create} />;
  }

  const matches = filterUsers(users, query);
  return (
    <SectionCard rows label="Users">
      <div className="flex items-center gap-2 px-5 py-3">
        <SearchInput label="Search users" query={query} onChange={setQuery} />
        <RefreshButton
          className="ml-auto"
          label="Refresh users"
          loading={fetching}
          onClick={onReload}
        />
        {create}
      </div>
      {loadError && (
        <div className="px-5 py-3">
          <ErrorBanner
            message={`Couldn’t refresh users: ${loadError}`}
            onRetry={onReload}
            retrying={fetching}
          />
        </div>
      )}
      {matches.length === 0 ? (
        <SectionEmpty>Nobody matches “{query.trim()}”</SectionEmpty>
      ) : (
        <UsersList users={matches} allUsers={users} meId={meId} actions={actions} />
      )}
    </SectionCard>
  );
}
