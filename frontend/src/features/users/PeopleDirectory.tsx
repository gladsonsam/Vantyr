import { useEffect, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { Users, Plus, RefreshCw, Search, KeyRound } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Switch } from "@/components/common/SettingsSwitch";
import { Avatar, AvatarFallback } from "@vantyr/ui/components/avatar";
import {
  Dialog,
  DialogContent,
  DialogTitle,
  DialogDescription,
} from "@vantyr/ui/components/dialog";
import { Input } from "@vantyr/ui/components/input";
import { errorText, get, postJsonRes } from "@/api/client";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import { EditPersonForm } from "@/features/network/household/HouseholdForms";
import { UsersDirectory, type UsersDirectoryProps } from "./UsersDirectory";
import { ManageMenu } from "./UsersList";
import { DashboardUserAvatar } from "./DashboardUserAvatar";

const personSchema = z.object({
  id: z.uuid(),
  display_name: z.string(),
  is_default_profile: z.boolean(),
  note: z.string().nullable(),
  created_at: z.string(),
  household_id: z.uuid(),
  account_user_id: z.uuid().nullable(),
  username: z.string().nullable(),
  role: z.string().nullable(),
  can_sign_in: z.boolean(),
  sign_in_method: z.string(),
  directory_active: z.boolean().nullable(),
});
const listSchema = z.object({
  people: z.array(personSchema),
  directory_connected: z.boolean(),
  directory_synced_at: z.string().nullable(),
});
type Person = z.infer<typeof personSchema>;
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
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const qc = useQueryClient();
  const [search, setSearch] = useState("");
  const [addOpen, setAddOpen] = useState(false);
  const [name, setName] = useState("");
  const [setup, setSetup] = useState<Person | null>(null);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const base = `/network/households/${home}/people`;
  const query = useQuery({
    queryKey: ["network", home, "inventory", "people-directory"],
    queryFn: async () => listSchema.parse(await get(base)),
    enabled: !!home,
    retry: false,
  });
  const refresh = async () => {
    await Promise.all([
      qc.invalidateQueries({ queryKey: ["network", home] }),
      Promise.resolve(props.onReload()),
    ]);
  };
  const sync = useMutation({
    mutationFn: () => postJsonRes(`${base}/sync`, {}),
    onSuccess: refresh,
  });
  const syncDirectory = sync.mutate;
  const syncedOnOpen = useRef("");
  useEffect(() => {
    if (!home || !query.data?.directory_connected || syncedOnOpen.current === home) return;
    const last = query.data.directory_synced_at ? Date.parse(query.data.directory_synced_at) : 0;
    if (last && Date.now() - last < 300000) return;
    syncedOnOpen.current = home;
    syncDirectory();
  }, [home, query.data?.directory_connected, query.data?.directory_synced_at, syncDirectory]);
  const reconcile = useMutation({
    mutationFn: () => postJsonRes(`${base}/reconcile`, {}),
    onSuccess: refresh,
  });
  const bootstrap = useMutation({
    mutationFn: () =>
      postJsonRes("/network/bootstrap", {
        name: "Home",
        timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      }),
    onSettled: () => qc.invalidateQueries({ queryKey: ["network"] }),
  });
  const bootstrapHome = bootstrap.mutate;
  const bootstrapped = useRef(false);
  useEffect(() => {
    if (access.state === "setup" && !bootstrapped.current) {
      bootstrapped.current = true;
      bootstrapHome();
    }
  }, [access.state, bootstrapHome]);
  const reconcileAccounts = reconcile.mutate;
  const reconciled = useRef("");
  useEffect(() => {
    if (!home || !query.data || !props.users) return;
    const signature = `${home}:${props.users
      .map((user) => user.id)
      .sort()
      .join(",")}`;
    if (reconciled.current === signature) return;
    const known = new Set(query.data.people.map((person) => person.account_user_id));
    if (props.users.some((user) => !known.has(user.id))) {
      reconciled.current = signature;
      reconcileAccounts();
    }
  }, [home, props.users, query.data, reconcileAccounts]);
  const add = useMutation({
    mutationFn: () =>
      postJsonRes(`/network/households/${home}/persons`, { display_name: name.trim() }),
    onSuccess: async () => {
      setAddOpen(false);
      setName("");
      await refresh();
    },
  });
  const signin = useMutation({
    mutationFn: ({
      person,
      enabled,
      local,
    }: {
      person: Person;
      enabled: boolean;
      local?: boolean;
    }) =>
      postJsonRes(`${base}/${person.id}/sign-in`, {
        enabled,
        ...(local ? { username: username.trim(), password } : {}),
      }),
    onSuccess: async () => {
      setSetup(null);
      setPassword("");
      await refresh();
    },
  });
  if (access.state === "setup")
    return (
      <p role={bootstrap.isError ? "alert" : "status"} className="text-sm text-muted-foreground">
        {bootstrap.isError ? errorText(bootstrap.error) : "Preparing your people…"}
        {bootstrap.isError ? (
          <Button variant="ghost" size="sm" onClick={() => bootstrap.mutate()}>
            Try again
          </Button>
        ) : null}
      </p>
    );
  if (!home) return <UsersDirectory {...props} />;
  const people = query.data?.people ?? [];
  const matches = people.filter((person) =>
    `${person.display_name} ${person.username ?? ""}`
      .toLocaleLowerCase()
      .includes(search.toLocaleLowerCase()),
  );
  const error = query.error ?? sync.error ?? signin.error ?? reconcile.error;
  return (
    <section className="space-y-5" aria-label="People">
      <PeopleToolbar
        people={people}
        sync={sync}
        query={query}
        refresh={refresh}
        add={add}
        setAddOpen={setAddOpen}
      />
      {people.length > 6 ? (
        <label className="flex max-w-sm items-center gap-2 rounded-lg border px-3">
          <Search className="size-4 text-muted-foreground" aria-hidden="true" />
          <input
            aria-label="Search people"
            placeholder="Search people…"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            className="h-10 min-w-0 flex-1 bg-transparent text-sm outline-none"
          />
        </label>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
      {
        <PeopleResults
          query={query}
          matches={matches}
          props={props}
          signin={signin}
          setUsername={setUsername}
          setPassword={setPassword}
          setSetup={setSetup}
          home={home}
          people={people}
        />
      }
      <AddPersonDialog
        addOpen={addOpen}
        setAddOpen={setAddOpen}
        name={name}
        add={add}
        setName={setName}
      />
      <EnablePersonSigninDialog
        setup={setup}
        setSetup={setSetup}
        setPassword={setPassword}
        signin={signin}
        username={username}
        setUsername={setUsername}
        password={password}
      />
    </section>
  );
}

function EnablePersonSigninDialog({
  setup,
  setSetup,
  setPassword,
  signin,
  username,
  setUsername,
  password,
}: {
  setup: Person | null;
  setSetup: import("react").Dispatch<import("react").SetStateAction<Person | null>>;
  setPassword: import("react").Dispatch<import("react").SetStateAction<string>>;
  signin: import("@tanstack/react-query").UseMutationResult<
    unknown,
    Error,
    { person: Person; enabled: boolean; local?: boolean },
    unknown
  >;
  username: string;
  setUsername: import("react").Dispatch<import("react").SetStateAction<string>>;
  password: string;
}) {
  return (
    <Dialog
      open={setup !== null}
      onOpenChange={(open) => {
        if (!open) {
          setSetup(null);
          setPassword("");
        }
      }}
    >
      <DialogContent>
        <DialogTitle>Enable sign-in for {setup?.display_name}</DialogTitle>
        <DialogDescription>Set a Vantyr password for this person.</DialogDescription>
        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (setup) signin.mutate({ person: setup, enabled: true, local: true });
          }}
        >
          <label className="grid gap-1 text-sm">
            Username
            <Input
              autoComplete="off"
              value={username}
              onChange={(event) => setUsername(event.target.value)}
              required
              maxLength={120}
            />
          </label>
          <label className="grid gap-1 text-sm">
            Password
            <Input
              type="password"
              autoComplete="new-password"
              value={password}
              onChange={(event) => setPassword(event.target.value)}
              required
              minLength={8}
            />
          </label>
          <Button
            type="submit"
            disabled={signin.isPending || !username.trim() || password.length < 8}
          >
            {signin.isPending ? "Saving…" : "Enable sign-in"}
          </Button>
          {signin.isError ? (
            <p role="alert" className="text-sm text-destructive">
              {errorText(signin.error)}
            </p>
          ) : null}
        </form>
      </DialogContent>
    </Dialog>
  );
}

function PersonDirectoryRow({
  person,
  account,
  parent,
  disabled,
  signin,
  setUsername,
  setPassword,
  setSetup,
  props,
  home,
}: {
  person: Person;
  account: import("../../api/types/generated/DashboardUserRow").DashboardUserRow | undefined;
  parent: boolean;
  disabled: boolean;
  signin: import("@tanstack/react-query").UseMutationResult<
    unknown,
    Error,
    { person: Person; enabled: boolean; local?: boolean },
    unknown
  >;
  setUsername: import("react").Dispatch<import("react").SetStateAction<string>>;
  setPassword: import("react").Dispatch<import("react").SetStateAction<string>>;
  setSetup: import("react").Dispatch<import("react").SetStateAction<Person | null>>;
  props: UsersDirectoryProps;
  home: string;
}) {
  return (
    <li key={person.id} className="flex flex-wrap items-center gap-3 px-4 py-4">
      {account ? (
        <DashboardUserAvatar
          username={account.username}
          displayName={person.display_name}
          displayIcon={account.display_icon}
        />
      ) : (
        <Avatar>
          <AvatarFallback>{initials(person.display_name)}</AvatarFallback>
        </Avatar>
      )}
      <div className="min-w-0 flex-1">
        <p className="truncate font-medium">{person.display_name}</p>
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          {person.role === "admin" ? <span>Administrator</span> : null}
          {person.directory_active === false ? (
            <span>Disabled in Authentik</span>
          ) : person.sign_in_method === "sso" ? (
            <KeyRound className="size-3.5" aria-label="Single sign-on" />
          ) : null}
        </div>
      </div>
      <span
        title={
          parent
            ? "Administrator accounts keep sign-in enabled"
            : person.directory_active === false
              ? "Enable this account in Authentik first"
              : "Allow this person to sign into Vantyr"
        }
      >
        <Switch
          aria-label={`Allow ${person.display_name} to sign in`}
          checked={person.can_sign_in}
          disabled={disabled}
          onCheckedChange={(enabled) => {
            signin.reset();
            if (enabled && !person.account_user_id) {
              setUsername(
                person.display_name
                  .toLocaleLowerCase()
                  .replace(/[^a-z0-9]+/g, ".")
                  .replace(/^\.|\.$/g, ""),
              );
              setPassword("");
              setSetup(person);
            } else signin.mutate({ person, enabled });
          }}
        />
      </span>
      <div className="flex min-w-24 justify-end">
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

function PeopleToolbar({
  people,
  sync,
  query,
  refresh,
  add,
  setAddOpen,
}: {
  people: Person[];
  sync: import("@tanstack/react-query").UseMutationResult<unknown, Error, void, unknown>;
  query: import("@tanstack/react-query").UseQueryResult<z.infer<typeof listSchema>>;
  refresh: () => Promise<void>;
  add: import("@tanstack/react-query").UseMutationResult<unknown, Error, void, unknown>;
  setAddOpen: import("react").Dispatch<import("react").SetStateAction<boolean>>;
}) {
  return (
    <div className="flex flex-wrap items-center gap-3">
      <span className="mr-auto inline-flex items-center gap-2 text-sm text-muted-foreground">
        <Users className="size-4" aria-hidden="true" />
        {people.length} {people.length === 1 ? "person" : "people"}
      </span>
      <Button
        variant="outline"
        size="sm"
        disabled={sync.isPending || query.isFetching}
        onClick={() => (query.data?.directory_connected ? sync.mutate() : void refresh())}
      >
        <RefreshCw
          className={`size-4 ${sync.isPending || query.isFetching ? "animate-spin" : ""}`}
          aria-hidden="true"
        />
        {query.data?.directory_connected ? "Sync Authentik" : "Refresh"}
      </Button>
      <Button
        size="sm"
        onClick={() => {
          add.reset();
          setAddOpen(true);
        }}
      >
        <Plus className="size-4" aria-hidden="true" />
        Add person
      </Button>
    </div>
  );
}

function AddPersonDialog({
  addOpen,
  setAddOpen,
  name,
  add,
  setName,
}: {
  addOpen: boolean;
  setAddOpen: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  name: string;
  add: import("@tanstack/react-query").UseMutationResult<unknown, Error, void, unknown>;
  setName: import("react").Dispatch<import("react").SetStateAction<string>>;
}) {
  return (
    <Dialog open={addOpen} onOpenChange={setAddOpen}>
      <DialogContent>
        <DialogTitle>Add person</DialogTitle>
        <DialogDescription>
          Assign their devices now. Sign-in can be enabled later.
        </DialogDescription>
        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (name.trim()) add.mutate();
          }}
        >
          <Input
            aria-label="Person's name"
            placeholder="Name"
            maxLength={120}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
          <Button type="submit" disabled={!name.trim() || add.isPending}>
            {add.isPending ? "Adding…" : "Add person"}
          </Button>
          {add.isError ? (
            <p role="alert" className="text-sm text-destructive">
              {errorText(add.error)}
            </p>
          ) : null}
        </form>
      </DialogContent>
    </Dialog>
  );
}

function PeopleResults({
  query,
  matches,
  props,
  signin,
  setUsername,
  setPassword,
  setSetup,
  home,
  people,
}: {
  query: import("@tanstack/react-query").UseQueryResult<z.infer<typeof listSchema>>;
  matches: Person[];
  props: UsersDirectoryProps;
  signin: import("@tanstack/react-query").UseMutationResult<
    unknown,
    Error,
    { person: Person; enabled: boolean; local?: boolean },
    unknown
  >;
  setUsername: import("react").Dispatch<import("react").SetStateAction<string>>;
  setPassword: import("react").Dispatch<import("react").SetStateAction<string>>;
  setSetup: import("react").Dispatch<import("react").SetStateAction<Person | null>>;
  home: string;
  people: Person[];
}) {
  if (query.isPending) return <div className="h-40 animate-pulse rounded-xl bg-muted/30" />;
  return (
    <div className="overflow-hidden rounded-xl border border-border/70">
      <div className="flex items-center justify-between bg-muted/20 px-4 py-2 text-xs font-medium text-muted-foreground">
        <span>Person</span>
        <span className="mr-28">Can sign in</span>
      </div>
      <ul className="divide-y divide-border/50">
        {matches.map((person) => {
          const account = props.users?.find((user) => user.id === person.account_user_id);
          const parent = person.role === "admin";
          const disabled =
            signin.isPending ||
            parent ||
            (person.directory_active === false && !person.can_sign_in);
          return (
            <PersonDirectoryRow
              person={person}
              account={account}
              parent={parent}
              disabled={disabled}
              signin={signin}
              setUsername={setUsername}
              setPassword={setPassword}
              setSetup={setSetup}
              props={props}
              home={home}
              key={person.id}
            />
          );
        })}
        {!matches.length ? (
          <li className="px-4 py-8 text-sm text-muted-foreground">
            {people.length ? "No matching people." : "Add your first person."}
          </li>
        ) : null}
      </ul>
    </div>
  );
}
