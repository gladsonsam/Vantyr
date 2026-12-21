import type { NetworkPerson } from "@/api/types";
import type { UseMutationResult } from "@tanstack/react-query";
import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, Check, Sparkles } from "lucide-react";
import { Avatar, AvatarFallback } from "@vantyr/ui/components/avatar";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Input } from "@vantyr/ui/components/input";
import { putJson, postJsonRes, errorText } from "@/api/client";
import { networkQueries } from "@/api/queries/network";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";
import { suggestsPerson } from "../lib/personSuggestions";
function initials(name: string) {
  return name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((word) => word[0]?.toUpperCase())
    .join("");
}

/** Quick ownership editing: who uses this device. Login identity is separate. Mount it while open. */
export function DevicePeopleDialog({
  device,
  open,
  onOpenChange,
}: {
  device: DeviceRow;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const [name, setName] = useState("");
  const qc = useQueryClient();
  const persons = useQuery({
    ...networkQueries.persons(home),
    enabled: open && !!home,
    retry: false,
  });
  const selected = new Set(device.people.map(({ person }) => person.id));
  const mutation = useMutation({
    mutationFn: async (change: { ids: string[]; newName?: string }) => {
      let ids = change.ids;
      if (change.newName) {
        const created = await postJsonRes<{ id: string }>(`/network/households/${home}/persons`, {
          display_name: change.newName,
        });
        ids = [...ids, created.id];
        // Keep a newly created person in the cache even if the assignment needs retrying.
        await qc.invalidateQueries({ queryKey: networkQueries.persons(home).queryKey });
        setName("");
      }
      await putJson(`/network/households/${home}/devices/${device.deviceId}/people`, {
        person_ids: ids,
        device_ids: device.members?.map((member) => member.id) ?? [device.deviceId],
      });
    },
    onSuccess: () => qc.invalidateQueries({ queryKey: ["network", home] }),
  });
  const choices = [...(persons.data?.persons ?? [])].sort(
    (a, b) =>
      Number(suggestsPerson(device.label, b.display_name)) -
        Number(suggestsPerson(device.label, a.display_name)) ||
      a.display_name.localeCompare(b.display_name),
  );
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DevicePeopleEditor
        persons={persons}
        choices={choices}
        selected={selected}
        device={device}
        mutation={mutation}
        name={name}
        setName={setName}
      />
    </Dialog>
  );
}

function DevicePersonChoices({
  choices,
  selected,
  device,
  mutation,
}: {
  choices: NetworkPerson[];
  selected: Set<string>;
  device: DeviceRow;
  mutation: UseMutationResult<void, Error, { ids: string[]; newName?: string }, unknown>;
}) {
  return (
    <ul className="max-h-56 overflow-y-auto">
      {choices.map((person) => {
        const checked = selected.has(person.id);
        const suggested = !checked && suggestsPerson(device.label, person.display_name);
        return (
          <li key={person.id}>
            <Button
              type="button"
              variant="ghost"
              role="checkbox"
              aria-checked={checked}
              disabled={mutation.isPending}
              onClick={() =>
                mutation.mutate({
                  ids: checked
                    ? [...selected].filter((id) => id !== person.id)
                    : [...selected, person.id],
                })
              }
              className="h-auto w-full justify-start gap-3 px-2 py-2.5 text-left font-normal"
            >
              <Avatar size="sm">
                <AvatarFallback>{initials(person.display_name)}</AvatarFallback>
              </Avatar>
              <span className="min-w-0 flex-1 truncate text-sm">{person.display_name}</span>
              {suggested ? (
                <Sparkles
                  className="size-3.5 text-amber-400"
                  aria-label="Suggested from device name"
                />
              ) : null}
              <span
                className={`flex size-4 items-center justify-center rounded border ${checked ? "border-foreground bg-foreground text-background" : "border-border"}`}
              >
                {checked ? <Check className="size-3" aria-hidden="true" /> : null}
              </span>
            </Button>
          </li>
        );
      })}
      {!choices.length ? (
        <li className="py-2 text-sm text-muted-foreground">Add someone below.</li>
      ) : null}
    </ul>
  );
}

function DevicePeopleEditor({
  persons,
  choices,
  selected,
  device,
  mutation,
  name,
  setName,
}: {
  persons: import("@tanstack/react-query").UseQueryResult<{ persons: NetworkPerson[] }, Error>;
  choices: NetworkPerson[];
  selected: Set<string>;
  device: DeviceRow;
  mutation: UseMutationResult<void, Error, { ids: string[]; newName?: string }, unknown>;
  name: string;
  setName: import("react").Dispatch<import("react").SetStateAction<string>>;
}) {
  return (
    <DialogContent className="sm:max-w-sm">
      <DialogTitle>Assign people</DialogTitle>
      <DialogDescription>
        Labels who uses {device.label}. It does not verify who is using it right now.
      </DialogDescription>
      {persons.isPending ? (
        <p className="text-sm text-muted-foreground">Loading…</p>
      ) : persons.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(persons.error)}
        </p>
      ) : (
        <DevicePersonChoices
          choices={choices}
          selected={selected}
          device={device}
          mutation={mutation}
        />
      )}
      <form
        className="flex gap-2 border-t pt-3"
        onSubmit={(event) => {
          event.preventDefault();
          if (name.trim()) mutation.mutate({ ids: [...selected], newName: name.trim() });
        }}
      >
        <Input
          aria-label="New person's name"
          placeholder="New person…"
          maxLength={120}
          value={name}
          onChange={(event) => setName(event.target.value)}
          disabled={mutation.isPending}
          className="flex-1"
        />
        <Button
          type="submit"
          variant="outline"
          size="icon"
          disabled={!name.trim() || mutation.isPending}
          aria-label="Add and assign person"
        >
          <Plus className="size-4" />
        </Button>
      </form>
      {mutation.isPending ? (
        <p role="status" className="text-xs text-muted-foreground">
          Saving…
        </p>
      ) : null}
      {mutation.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(mutation.error)}
        </p>
      ) : null}
    </DialogContent>
  );
}
