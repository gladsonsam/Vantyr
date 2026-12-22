import { Fingerprint, KeyRound, Trash2, UserPen } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import { dashboardRoleLabel, type DashboardRole, type DashboardUser } from "@/api/types";
import { cn } from "@/lib/utils";
import { DashboardUserAvatar } from "./DashboardUserAvatar";
import { ROLE_OPTIONS } from "./roles";
import { createdOn, deleteBlock, roleChangeBlock, userLabel } from "./userDirectory";

export interface UserActions {
  onEdit: (user: DashboardUser) => void;
  onSetRole: (user: DashboardUser, role: DashboardRole) => void;
  onResetPassword: (user: DashboardUser) => void;
  onIdentities: (user: DashboardUser) => void;
  onDelete: (user: DashboardUser) => void;
}

/** Everything one row can do, in one menu. What can't be done says why instead of vanishing. */
export function ManageMenu({
  user,
  allUsers,
  meId,
  actions,
  allowDelete = true,
}: {
  allowDelete?: boolean;
  user: DashboardUser;
  allUsers: DashboardUser[];
  meId: string | null;
  actions: UserActions;
}) {
  const label = userLabel(user);
  const demoteBlock = user.role === "admin" ? roleChangeBlock(user, "operator", allUsers) : null;
  const removeBlock = deleteBlock(user, allUsers, meId);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="outline"
            size="sm"
            className="justify-self-end pointer-coarse:h-9"
            aria-label={`Manage ${label}`}
            data-manage-user={user.id}
          />
        }
      >
        Manage
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-56">
        <DropdownMenuItem onClick={() => actions.onEdit(user)}>
          <UserPen /> Edit profile
        </DropdownMenuItem>
        <DropdownMenuSub>
          <DropdownMenuSubTrigger>Change role</DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="w-64">
            <DropdownMenuRadioGroup
              value={user.role}
              onValueChange={(value) => actions.onSetRole(user, value as DashboardRole)}
            >
              {ROLE_OPTIONS.map((o) => (
                <DropdownMenuRadioItem
                  key={o.value}
                  value={o.value}
                  disabled={
                    o.value !== user.role && roleChangeBlock(user, o.value, allUsers) !== null
                  }
                >
                  <span className="flex min-w-0 flex-col">
                    {o.label}
                    <span className="text-xs text-muted-foreground">{o.description}</span>
                  </span>
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
            {demoteBlock && (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuLabel className="text-xs font-normal whitespace-normal">
                  {demoteBlock}
                </DropdownMenuLabel>
              </>
            )}
          </DropdownMenuSubContent>
        </DropdownMenuSub>
        <DropdownMenuItem onClick={() => actions.onResetPassword(user)}>
          <KeyRound /> Reset password
        </DropdownMenuItem>
        <DropdownMenuItem onClick={() => actions.onIdentities(user)}>
          <Fingerprint /> Linked identities
        </DropdownMenuItem>
        {allowDelete ? (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              disabled={removeBlock !== null}
              onClick={() => actions.onDelete(user)}
            >
              <Trash2 />
              <span className="flex min-w-0 flex-col">
                Delete user
                {removeBlock && (
                  <span className="text-xs font-normal whitespace-normal text-muted-foreground">
                    {removeBlock}
                  </span>
                )}
              </span>
            </DropdownMenuItem>
          </>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Fixed action width so the columns line up under their headings. */
const ROW_GRID =
  "grid grid-cols-[minmax(0,1fr)_auto_5.5rem] items-center gap-x-6 px-5 sm:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_minmax(0,0.7fr)_minmax(0,0.8fr)_5.5rem]";

function UserRow({
  user,
  allUsers,
  meId,
  actions,
}: {
  user: DashboardUser;
  allUsers: DashboardUser[];
  meId: string | null;
  actions: UserActions;
}) {
  const label = userLabel(user);
  const created = createdOn(user.created_at);
  return (
    <li className={cn(ROW_GRID, "py-2.5 text-sm transition-colors hover:bg-muted/40")}>
      <div className="flex min-w-0 items-center gap-3">
        <DashboardUserAvatar
          username={user.username}
          displayName={user.display_name}
          displayIcon={user.display_icon}
          size={32}
        />
        <h3 className="truncate font-medium" title={label}>
          {label}
        </h3>
        {user.id === meId && <span className="shrink-0 text-muted-foreground">You</span>}
      </div>
      <span className="truncate text-muted-foreground max-sm:hidden" title={user.username}>
        {user.username}
      </span>
      <span className="text-muted-foreground">{dashboardRoleLabel(user.role)}</span>
      <span className="truncate text-muted-foreground max-sm:hidden" title={created?.full}>
        {created?.short}
      </span>
      <ManageMenu user={user} allUsers={allUsers} meId={meId} actions={actions} />
    </li>
  );
}

/** One row per account, the same on every screen size. */
export function UsersList({
  users,
  allUsers,
  meId,
  actions,
}: {
  users: DashboardUser[];
  allUsers: DashboardUser[];
  meId: string | null;
  actions: UserActions;
}) {
  return (
    <div>
      <div
        aria-hidden
        className={cn(
          ROW_GRID,
          "border-b border-border/50 py-2 text-xs font-medium text-muted-foreground max-sm:hidden",
        )}
      >
        <span>Name</span>
        <span>Username</span>
        <span>Role</span>
        <span>Created</span>
      </div>
      <ul aria-label="Users" className="divide-y divide-border/50">
        {users.map((u) => (
          <UserRow key={u.id} user={u} allUsers={allUsers} meId={meId} actions={actions} />
        ))}
      </ul>
    </div>
  );
}
