import { useId, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Copy, KeyRound, RefreshCw } from "lucide-react";
import { Link } from "react-router-dom";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import { familyKey, familyPortal, type FamilyMember } from "@/api/endpoints/familyPortal";
import type { NetworkPerson } from "@/api/types";
import { SettingsRow, SettingsSection } from "@/features/settings/components/SettingsLayout";

function MemberRow({
  home,
  member,
  persons,
}: {
  home: string;
  member: FamilyMember;
  persons: NetworkPerson[];
}) {
  const id = useId();
  const cache = useQueryClient();
  const [person, setPerson] = useState(member.person_id ?? "");
  const mutation = useMutation({
    mutationFn: (enabled: boolean) =>
      familyPortal.approve(home, member, enabled, enabled ? person : null),
    onSuccess: (value) => cache.setQueryData(familyKey(home), value),
    onError: () => {
      void cache.invalidateQueries({ queryKey: familyKey(home) });
    },
    retry: false,
  });
  return (
    <li className="space-y-2 px-5 py-4">
      <div className="flex flex-wrap items-center gap-3">
        <div className="min-w-0 flex-1">
          <p className="break-words font-medium">{member.display_name}</p>
          <p className="text-sm text-muted-foreground">
            {member.state === "approved"
              ? (persons.find((p) => p.id === member.person_id)?.display_name ?? "Approved")
              : member.state === "pending"
                ? "Waiting for approval"
                : "Sign-in removed"}
          </p>
        </div>
        {member.state !== "approved" ? (
          <>
            <label className="sr-only" htmlFor={id}>
              Family member for {member.display_name}
            </label>
            <select
              id={id}
              value={person}
              disabled={mutation.isPending}
              onChange={(e) => setPerson(e.target.value)}
              className="h-10 max-w-full rounded-lg border border-input bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring"
            >
              <option value="">Choose a person</option>
              {persons.map((p) => (
                <option value={p.id} key={p.id}>
                  {p.display_name}
                </option>
              ))}
            </select>
            <Button disabled={!person || mutation.isPending} onClick={() => mutation.mutate(true)}>
              Approve
            </Button>
          </>
        ) : null}
        {member.state !== "revoked" ? (
          <Button
            variant="outline"
            disabled={mutation.isPending}
            onClick={() => mutation.mutate(false)}
          >
            Remove access
          </Button>
        ) : null}
      </div>
      {member.state === "revoked" ? (
        <Link
          to="/network/router"
          className="inline-block text-sm text-primary underline underline-offset-4"
        >
          Check Wi-Fi access
        </Link>
      ) : null}
      {mutation.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(mutation.error)}
        </p>
      ) : null}
    </li>
  );
}

export function FamilyAccessSection({ home, persons }: { home: string; persons: NetworkPerson[] }) {
  const cache = useQueryClient();
  const settings = useQuery({
    queryKey: familyKey(home),
    queryFn: () => familyPortal.settings(home),
    retry: false,
  });
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState("");
  const change = useMutation({
    mutationFn: () => {
      if (!settings.data) throw new Error("Refresh family access and try again.");
      return familyPortal.configure(home, !settings.data.enabled, settings.data.revision);
    },
    onSuccess: (value) => cache.setQueryData(familyKey(home), value),
    onError: () => {
      void settings.refetch();
    },
    retry: false,
  });
  const data = settings.data;
  async function copy() {
    setCopyError("");
    try {
      await navigator.clipboard.writeText(
        new URL(`/family/${encodeURIComponent(home)}`, data?.callback_url ?? window.location.origin)
          .href,
      );
      setCopied(true);
    } catch {
      setCopyError("Couldn’t copy the link. Try again.");
    }
  }
  return (
    <SettingsSection title="Family sign-in" icon={<KeyRound />}>
      {settings.isPending ? (
        <div className="px-5 py-4">
          <Spinner />
        </div>
      ) : settings.isError ? (
        <div className="flex items-center gap-3 px-5 py-4">
          <p className="flex-1 text-sm" role="alert">
            Couldn’t load family sign-in.
          </p>
          <Button variant="outline" onClick={() => void settings.refetch()}>
            <RefreshCw className="size-4" aria-hidden="true" />
            Retry
          </Button>
        </div>
      ) : data ? (
        <>
          <SettingsRow
            label="Use your identity provider"
            description={data.enabled ? "Family sign-in is enabled." : "One login for your family."}
            layout="switch"
          >
            <Button
              variant="outline"
              disabled={change.isPending || (!data.enabled && !data.identity_provider_available)}
              onClick={() => change.mutate()}
            >
              {change.isPending ? <Spinner /> : data.enabled ? "Disable sign-in" : "Enable sign-in"}
            </Button>
          </SettingsRow>
          {change.isError ? (
            <p role="alert" className="px-5 py-3 text-sm text-destructive">
              {errorText(change.error)}
            </p>
          ) : null}
          {!data.identity_provider_available ? (
            <p className="px-5 py-3 text-sm text-muted-foreground">
              Connect an identity provider in the server configuration first.
            </p>
          ) : null}
          {data.enabled ? (
            <div className="flex flex-wrap items-center gap-3 px-5 py-4">
              <p className="flex-1 text-sm text-muted-foreground">
                Share this link with your family.
              </p>
              <Button variant="outline" onClick={() => void copy()}>
                <Copy className="size-4" aria-hidden="true" />
                {copied ? "Copied" : "Copy sign-in link"}
              </Button>
            </div>
          ) : null}
          {copyError ? (
            <p role="alert" className="px-5 text-sm text-destructive">
              {copyError}
            </p>
          ) : null}
          {data.members.length ? (
            <ul className="divide-y divide-border border-t border-border">
              {data.members.map((member) => (
                <MemberRow
                  key={`${member.id}:${member.revision}`}
                  home={home}
                  member={member}
                  persons={persons}
                />
              ))}
            </ul>
          ) : (
            <p className="px-5 py-4 text-sm text-muted-foreground">
              Family members appear here after signing in.
            </p>
          )}
          {data.callback_url ? (
            <details className="border-t border-border px-5 py-4">
              <summary className="cursor-pointer text-sm text-muted-foreground">
                Provider setup
              </summary>
              <p className="mt-3 text-sm">Allow this redirect address in your identity provider:</p>
              <code className="mt-2 block break-all text-xs">{data.callback_url}</code>
            </details>
          ) : null}
        </>
      ) : null}
    </SettingsSection>
  );
}
