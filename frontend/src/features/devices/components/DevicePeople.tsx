import type { NetworkPerson } from "@/api/types";
import type { UseMutationResult } from "@tanstack/react-query";
import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown, Plus, UserRound, Check, Sparkles } from "lucide-react";
import { Avatar, AvatarFallback } from "@vantyr/ui/components/avatar";
import { Popover, PopoverContent, PopoverTrigger } from "@vantyr/ui/components/popover";
import { Button } from "@vantyr/ui/components/button";
import { HelpTip } from "@/components/common/HelpTip";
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

/** Quick ownership editing where the owner is shown. Login identity is separate. */
export function DevicePeople({ device }: { device: DeviceRow }) {
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const qc = useQueryClient();
  const grant = useQuery({
    ...networkQueries.grants(home),
    enabled: !!home && !!device.deviceId,
    retry: false,
    staleTime: 60000,
  });
  const persons = useQuery({
    ...networkQueries.persons(home),
    enabled: open && grant.isSuccess,
    retry: false,
  });
  const selected = new Set(device.people.map(({ person }) => person.id));
  const people = [
    ...new Map(device.people.map((entry) => [entry.person.id, entry.person])).values(),
  ];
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
  const label = people.length
    ? people.map((person) => person.display_name).join(", ")
    : "No one assigned";
  const canEdit = grant.isSuccess && !!device.deviceId;
  const choices = [...(persons.data?.persons ?? [])].sort(
    (a, b) =>
      Number(suggestsPerson(device.label, b.display_name)) -
        Number(suggestsPerson(device.label, a.display_name)) ||
      a.display_name.localeCompare(b.display_name),
  );
  const content = (
    <>
      {people.length ? (
        <span className="flex -space-x-1.5">
          {people.slice(0, 3).map((person) => (
            <Avatar key={person.id} size="sm">
              <AvatarFallback>{initials(person.display_name)}</AvatarFallback>
            </Avatar>
          ))}
        </span>
      ) : (
        <UserRound className="size-4" aria-hidden="true" />
      )}
      <span className="max-w-56 truncate">{label}</span>
    </>
  );
  return (
    <div className="flex items-center gap-2" aria-label="Who uses this device">
      {canEdit ? (
        <Popover
          open={open}
          onOpenChange={(value) => {
            setOpen(value);
            if (value) mutation.reset();
          }}
        >
          <PopoverTrigger
            render={
              <button
                type="button"
                className="flex items-center gap-2 rounded-lg px-2 py-1.5 text-sm text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring"
                aria-label={`Assign people to ${device.label}: ${label}`}
              />
            }
          >
            {content}
            <ChevronDown className="size-3.5" aria-hidden="true" />
          </PopoverTrigger>
          <DevicePeopleEditor
            persons={persons}
            choices={choices}
            selected={selected}
            device={device}
            mutation={mutation}
            name={name}
            setName={setName}
          />
        </Popover>
      ) : (
        <span className="flex items-center gap-2 text-sm text-muted-foreground">{content}</span>
      )}
      <HelpTip label="About this assignment">
        Labels who uses this device. It does not verify who is using it right now.
      </HelpTip>
    </div>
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
            <button
              type="button"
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
              className="flex w-full items-center gap-3 rounded-lg px-2 py-2.5 text-left hover:bg-muted/50 focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-50"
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
            </button>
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
    <PopoverContent align="end" className="w-80 max-w-[calc(100vw-2rem)] space-y-3">
      <p className="text-sm font-medium">Assign people</p>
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
        <input
          aria-label="New person's name"
          placeholder="New person…"
          maxLength={120}
          value={name}
          onChange={(event) => setName(event.target.value)}
          disabled={mutation.isPending}
          className="h-9 min-w-0 flex-1 rounded-lg border bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring"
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
    </PopoverContent>
  );
}
