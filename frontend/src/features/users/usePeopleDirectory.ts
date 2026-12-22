import { useEffect, useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { get, postJsonRes } from "@/api/client";
import type { DashboardUser } from "@/api/types";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";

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

export type Person = z.infer<typeof personSchema>;

const NO_PEOPLE: Person[] = [];
const DIRECTORY_STALE_MS = 300_000;

export interface SigninChange {
  person: Person;
  enabled: boolean;
  /** A new local account, for someone who has none yet. */
  local?: { username: string; password: string };
}

/**
 * The household's people with everything the page does to them. Opening it also prepares a missing household,
 * syncs a stale directory and adds accounts that have no person yet.
 */
export function usePeopleDirectory(users: DashboardUser[] | undefined, reloadUsers: () => void) {
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const qc = useQueryClient();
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
      Promise.resolve(reloadUsers()),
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
    if (last && Date.now() - last < DIRECTORY_STALE_MS) return;
    syncedOnOpen.current = home;
    syncDirectory();
  }, [home, query.data?.directory_connected, query.data?.directory_synced_at, syncDirectory]);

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

  const reconcile = useMutation({
    mutationFn: () => postJsonRes(`${base}/reconcile`, {}),
    onSuccess: refresh,
  });
  const reconcileAccounts = reconcile.mutate;
  const reconciled = useRef("");
  useEffect(() => {
    if (!home || !query.data || !users) return;
    const signature = `${home}:${users
      .map((user) => user.id)
      .sort()
      .join(",")}`;
    if (reconciled.current === signature) return;
    const known = new Set(query.data.people.map((person) => person.account_user_id));
    if (users.some((user) => !known.has(user.id))) {
      reconciled.current = signature;
      reconcileAccounts();
    }
  }, [home, users, query.data, reconcileAccounts]);

  const add = useMutation({
    mutationFn: (name: string) =>
      postJsonRes(`/network/households/${home}/persons`, { display_name: name }),
    onSuccess: refresh,
  });
  const signin = useMutation({
    mutationFn: ({ person, enabled, local }: SigninChange) =>
      postJsonRes(`${base}/${person.id}/sign-in`, { enabled, ...local }),
    onSuccess: refresh,
  });

  return {
    home,
    needsSetup: access.state === "setup",
    bootstrap,
    query,
    people: query.data?.people ?? NO_PEOPLE,
    directoryConnected: Boolean(query.data?.directory_connected),
    refresh,
    sync,
    reconcile,
    add,
    signin,
  };
}

export type PeopleDirectoryState = ReturnType<typeof usePeopleDirectory>;
