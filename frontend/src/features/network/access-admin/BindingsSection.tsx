import { useState } from "react";
import { ChevronRight, UserRoundX } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { errorText } from "@/api";
import { networkQueries, useBindingMutations, useBindings } from "@/api/queries/network";
import type { NetworkBinding } from "@/api/types";
import { userQueries } from "@/api/queries/users";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { QueryError } from "@/features/network/components/QueryError";
import { PageLoading } from "@/features/network/components/PageLoading";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { RowActions } from "@/features/network/components/RowActions";
import { FormDialog } from "@/features/network/household/FormDialog";
import { cn } from "@/lib/utils";
import { DeviceAuthorizations } from "./DeviceAuthorizations";

function AddBindingForm({
  household,
  persons,
  users,
}: {
  household: string;
  persons: { id: string; display_name: string }[];
  users: { id: string; username: string; display_name: string }[] | null;
}) {
  const { create } = useBindingMutations(household);
  const [person, setPerson] = useState<string | null>(null);
  const [user, setUser] = useState<string | null>(null);
  const [userId, setUserId] = useState("");
  const chosenUser = users ? user : userId.trim() || null;
  return (
    <FormDialog
      trigger="Link account"
      title="Link an account"
      submitLabel="Link"
      disabledReason={persons.length === 0 ? "Add a person on the People page first." : undefined}
      canSubmit={Boolean(person && chosenUser)}
      onSubmit={() =>
        create.mutateAsync({ person_id: person as string, user_id: chosenUser as string })
      }
      onReset={() => {
        setPerson(null);
        setUser(null);
        setUserId("");
      }}
    >
      <div className="space-y-2">
        <Label htmlFor="bind-person">Person</Label>
        <Select value={person} onValueChange={(v) => setPerson(v as string | null)}>
          <SelectTrigger id="bind-person" className="w-full">
            <SelectValue placeholder="Choose a person" />
          </SelectTrigger>
          <SelectContent>
            {persons.map((p) => (
              <SelectItem key={p.id} value={p.id}>
                {p.display_name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      <div className="space-y-2">
        <Label htmlFor="bind-user">Signs in as</Label>
        {users ? (
          <Select value={user} onValueChange={(v) => setUser(v as string | null)}>
            <SelectTrigger id="bind-user" className="w-full">
              <SelectValue placeholder="Choose an account" />
            </SelectTrigger>
            <SelectContent>
              {users.map((u) => (
                <SelectItem key={u.id} value={u.id}>
                  {u.display_name || u.username}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : (
          <>
            <Input
              id="bind-user"
              value={userId}
              onChange={(event) => setUserId(event.target.value)}
              placeholder="Account ID"
            />
            <p className="text-xs text-muted-foreground">
              You can’t see the list of accounts, so enter the ID.
            </p>
          </>
        )}
      </div>
    </FormDialog>
  );
}

// Names come from the server on each link; ids are only the fallback.
const personName = (b: NetworkBinding) => b.person_display_name || b.person_id;
const accountName = (b: NetworkBinding) =>
  b.dashboard_display_name || b.dashboard_username || b.dashboard_user;

function BindingRows({
  household,
  binding,
  busy,
  onRevoke,
}: {
  household: string;
  binding: NetworkBinding;
  busy: boolean;
  onRevoke: () => Promise<unknown>;
}) {
  const [open, setOpen] = useState(false);
  const person = personName(binding);
  return (
    <>
      <TableRow className={cn(open && "border-b-0")}>
        <TableCell className="max-w-0">
          <button
            type="button"
            aria-expanded={open}
            aria-label={`Devices ${person} may set up`}
            onClick={() => setOpen(!open)}
            className="flex max-w-full items-center gap-3 rounded-sm font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
          >
            <ChevronRight
              aria-hidden="true"
              className={cn("size-4 shrink-0 text-muted-foreground", open && "rotate-90")}
            />
            <span className="truncate" title={person}>
              {person}
            </span>
          </button>
        </TableCell>
        <TableCell
          className="max-w-48 truncate text-muted-foreground"
          title={binding.dashboard_username || undefined}
        >
          {accountName(binding)}
        </TableCell>
        <TableCell className="whitespace-nowrap text-muted-foreground max-sm:hidden">
          <TimeAgo iso={binding.created_at} />
        </TableCell>
        <TableCell className={binding.active ? "text-success" : "text-muted-foreground"}>
          {binding.active ? "Linked" : "Ended"}
        </TableCell>
        <TableCell className="w-px">
          {binding.active ? (
            <RowActions
              name={person}
              actions={[
                {
                  label: "Unlink",
                  icon: <UserRoundX />,
                  disabled: busy,
                  confirm: {
                    title: `Unlink ${person}?`,
                    detail: "Every device they set up is signed out and must be set up again.",
                  },
                  onSelect: onRevoke,
                },
              ]}
            />
          ) : null}
        </TableCell>
      </TableRow>
      {open ? (
        <TableRow className="hover:bg-transparent">
          <TableCell colSpan={5}>
            <DeviceAuthorizations
              household={household}
              binding={binding.id}
              active={binding.active}
            />
          </TableCell>
        </TableRow>
      ) : null}
    </>
  );
}

/** Which account signs in as which person. */
export function BindingsSection({ household }: { household: string }) {
  const bindings = useBindings(household);
  const persons = useQuery(networkQueries.persons(household));
  const users = useQuery({ ...userQueries.list(), retry: false });
  const { revoke } = useBindingMutations(household);

  if (bindings.isPending) return <PageLoading />;
  if (bindings.isError)
    return (
      <QueryError
        title="Linked accounts"
        error={bindings.error}
        scope="network_admin"
        onRetry={() => void bindings.refetch()}
      />
    );

  const rows = bindings.data.bindings;
  return (
    <SectionCard
      rows
      title="Linked accounts"
      action={
        <AddBindingForm
          household={household}
          persons={persons.data?.persons ?? []}
          users={users.data?.users ?? null}
        />
      }
    >
      {revoke.isError ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {errorText(revoke.error)}
        </p>
      ) : null}
      {rows.length === 0 ? (
        <SectionEmpty>No linked accounts yet</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead className="w-full">Person</TableHead>
              <TableHead>Signs in as</TableHead>
              <TableHead className="max-sm:hidden">Added</TableHead>
              <TableHead>Status</TableHead>
              <TableHead>
                <span className="sr-only">Actions</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((b) => (
              <BindingRows
                key={b.id}
                household={household}
                binding={b}
                busy={revoke.isPending}
                onRevoke={() => revoke.mutateAsync(b.id).catch(() => undefined)}
              />
            ))}
          </TableBody>
        </Table>
      )}
    </SectionCard>
  );
}
