import { useId, useState, type FormEvent } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { api } from "@/api";
import type { RouterConnection } from "@/api/endpoints/routers";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Spinner } from "@vantyr/ui/components/spinner";
import { RouterLoginFields } from "./RouterLoginFields";
import { loginReady, replaceLoginBody, replaceLoginError, type RouterLogin } from "./routerLogin";

export function ChangeRouterLogin({
  home,
  router,
  open,
  onOpenChange,
}: {
  home: string;
  router: RouterConnection;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        {/* Mounted only while open, so typed values are gone once it closes. */}
        <LoginForm home={home} router={router} close={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

function LoginForm({
  home,
  router,
  close,
}: {
  home: string;
  router: RouterConnection;
  close: () => void;
}) {
  const id = useId();
  const client = useQueryClient();
  // The server keeps the saved sign-in method, so only its fields are offered.
  const [login, setLogin] = useState<RouterLogin>({
    mode: router.auth_kind ?? "session",
    username: "",
    password: "",
    key: "",
  });
  const save = useMutation({
    gcTime: 0,
    retry: false,
    mutationFn: () =>
      api.networkRouterReplaceCredential(home, router.id, replaceLoginBody(router.revision, login)),
    onSuccess: () => {
      close();
      void client.invalidateQueries({ queryKey: ["network", home] });
    },
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (loginReady(login) && !save.isPending) save.mutate();
  };
  return (
    <form onSubmit={submit} className="grid gap-4">
      <DialogHeader>
        <DialogTitle>Change login</DialogTitle>
      </DialogHeader>
      <RouterLoginFields
        id={id}
        login={login}
        onChange={setLogin}
        disabled={save.isPending}
        replacing
      />
      {save.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {replaceLoginError(save.error)}
        </p>
      ) : null}
      <DialogFooter>
        <Button type="button" variant="outline" disabled={save.isPending} onClick={close}>
          Cancel
        </Button>
        <Button type="submit" disabled={!loginReady(login) || save.isPending}>
          {save.isPending ? <Spinner /> : null}
          Save
        </Button>
      </DialogFooter>
    </form>
  );
}
