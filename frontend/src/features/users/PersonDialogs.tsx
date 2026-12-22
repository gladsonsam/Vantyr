import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import { DialogError } from "./UserDialogParts";
import type { PeopleDirectoryState, Person } from "./usePeopleDirectory";

export function AddPersonDialog({
  open,
  onClose,
  add,
}: {
  open: boolean;
  onClose: () => void;
  add: PeopleDirectoryState["add"];
}) {
  const [name, setName] = useState("");
  const trimmed = name.trim();
  const close = () => {
    setName("");
    onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => !next && close()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Add person</DialogTitle>
        </DialogHeader>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (trimmed) add.mutate(trimmed, { onSuccess: close });
          }}
        >
          <label className="grid gap-1.5 text-sm font-medium">
            Name
            <Input maxLength={120} value={name} onChange={(event) => setName(event.target.value)} />
          </label>
          <DialogError
            prefix="Couldn’t add them"
            message={add.isError ? errorText(add.error) : null}
          />
          <DialogFooter>
            <Button type="button" variant="outline" onClick={close}>
              Cancel
            </Button>
            <Button type="submit" disabled={!trimmed || add.isPending}>
              {add.isPending && <Spinner />} Add person
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const suggestedUsername = (name: string) =>
  name
    .toLocaleLowerCase()
    .replace(/[^a-z0-9]+/g, ".")
    .replace(/^\.|\.$/g, "");

/** Gives someone without an account a username and password. */
export function EnableSigninDialog({
  person,
  onClose,
  signin,
}: {
  person: Person | null;
  onClose: () => void;
  signin: PeopleDirectoryState["signin"];
}) {
  return (
    <Dialog open={person !== null} onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle className="break-words">
            Enable sign-in for {person?.display_name}
          </DialogTitle>
        </DialogHeader>
        {person && (
          <EnableSigninForm key={person.id} person={person} onClose={onClose} signin={signin} />
        )}
      </DialogContent>
    </Dialog>
  );
}

function EnableSigninForm({
  person,
  onClose,
  signin,
}: {
  person: Person;
  onClose: () => void;
  signin: PeopleDirectoryState["signin"];
}) {
  const [username, setUsername] = useState(() => suggestedUsername(person.display_name));
  const [password, setPassword] = useState("");
  const local = { username: username.trim(), password };
  return (
    <form
      className="grid gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        signin.mutate({ person, enabled: true, local }, { onSuccess: onClose });
      }}
    >
      <label className="grid gap-1.5 text-sm font-medium">
        Username
        <Input
          autoComplete="off"
          value={username}
          onChange={(event) => setUsername(event.target.value)}
          required
          maxLength={120}
        />
      </label>
      <label className="grid gap-1.5 text-sm font-medium">
        Password
        <Input
          type="password"
          autoComplete="new-password"
          placeholder="At least 8 characters"
          value={password}
          onChange={(event) => setPassword(event.target.value)}
          required
          minLength={8}
        />
      </label>
      <DialogError
        prefix="Couldn’t enable sign-in"
        message={signin.isError ? errorText(signin.error) : null}
      />
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onClose}>
          Cancel
        </Button>
        <Button type="submit" disabled={signin.isPending || !local.username || password.length < 8}>
          {signin.isPending && <Spinner />} Enable sign-in
        </Button>
      </DialogFooter>
    </form>
  );
}
