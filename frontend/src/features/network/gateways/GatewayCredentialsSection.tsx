import { useState } from "react";
import { Ban, Plus, RefreshCw } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { errorText } from "@/api";
import { networkQueries, useGatewayCredentialMutations } from "@/api/queries/network";
import type { NetworkGateway, NetworkGatewayCredential } from "@/api/types";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Spinner } from "@vantyr/ui/components/spinner";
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
import { RowActions } from "@/features/network/components/RowActions";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn } from "@/lib/utils";
import { CredentialRequestFields } from "./CredentialRequestFields";
import {
  DEFAULT_CREDENTIAL_REQUEST,
  toCredentialBody,
  valuesFromCommands,
  type CredentialRequestValues,
} from "./credentialRequest";
import { commandNames } from "./gatewayStatusLib";
import type { IssuedToken } from "./IssuedTokenDialog";

function credentialState(credential: NetworkGatewayCredential): {
  label: string;
  text: string;
} {
  if (credential.revoked_at) return { label: "Revoked", text: "text-destructive" };
  if (new Date(credential.expires_at).getTime() < Date.now())
    return { label: "Expired", text: "text-warning" };
  return { label: "Active", text: "text-success" };
}

/** Asks for expiry and permissions, then issues. `onClose` unmounts it, so it always starts fresh. */
function RequestDialog({
  kind,
  title,
  submitLabel,
  initial,
  busy,
  error,
  onSubmit,
  onClose,
}: {
  kind: NetworkGateway["kind"];
  title: string;
  submitLabel: string;
  initial: CredentialRequestValues;
  busy: boolean;
  error: string | null;
  onSubmit: (values: ReturnType<typeof toCredentialBody>) => Promise<boolean>;
  onClose: () => void;
}) {
  const [values, setValues] = useState(initial);
  return (
    <Dialog
      open
      onOpenChange={(next) => {
        if (!next && !busy) onClose();
      }}
    >
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
        </DialogHeader>
        <CredentialRequestFields
          values={values}
          onChange={setValues}
          idPrefix={`cred-${submitLabel.toLowerCase().replace(/\W+/g, "-")}`}
          kind={kind}
        />
        {error ? (
          <p role="alert" className="text-sm text-destructive">
            {error}
          </p>
        ) : null}
        <DialogFooter>
          <Button
            disabled={busy}
            onClick={() =>
              void onSubmit(toCredentialBody(values, kind)).then((ok) => {
                if (ok) onClose();
              })
            }
          >
            {busy ? <Spinner /> : null}
            {submitLabel}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Worker credentials for one gateway. These are not a person’s proxy sign-in credential. */
export function GatewayCredentialsSection({
  household,
  gateway,
  isAdmin,
  onIssued,
}: {
  household: string;
  gateway: NetworkGateway;
  isAdmin: boolean;
  onIssued: (issued: IssuedToken) => void;
}) {
  const query = useQuery(networkQueries.gatewayCredentials(household, gateway.id));
  const { issue, rotate, revoke } = useGatewayCredentialMutations(household, gateway.id);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState<"new" | NetworkGatewayCredential | null>(null);
  const canChange = isAdmin && !gateway.revoked_at;

  const hand = (token: { token: string; expires_at: string }, commands: string[]) =>
    onIssued({
      token: token.token,
      expiresAt: token.expires_at,
      commands,
      gatewayLabel: gateway.label,
      gatewayKind: gateway.kind,
    });

  const issueNew = async (body: ReturnType<typeof toCredentialBody>) => {
    setError(null);
    try {
      hand(await issue.mutateAsync(body), body.commands);
      return true;
    } catch (e) {
      setError(errorText(e));
      return false;
    }
  };

  const rotateOne = async (
    credential: NetworkGatewayCredential,
    body: ReturnType<typeof toCredentialBody>,
  ) => {
    setError(null);
    try {
      hand(await rotate.mutateAsync({ credential: credential.id, ...body }), body.commands);
      return true;
    } catch (e) {
      setError(errorText(e));
      return false;
    }
  };

  const revokeOne = async (id: string) => {
    setError(null);
    try {
      await revoke.mutateAsync(id);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const ask = (next: "new" | NetworkGatewayCredential) => {
    setError(null);
    setAsking(next);
  };

  if (query.isError) {
    return (
      <QueryError
        title="Tokens"
        error={query.error}
        scope="network_admin"
        onRetry={() => void query.refetch()}
      />
    );
  }
  const credentials = query.data?.credentials ?? [];
  return (
    <SectionCard
      rows
      title="Tokens"
      help="What the gateway uses to connect to Vantyr. People sign in to the web proxy with something else."
      action={
        canChange ? (
          <Button variant="outline" size="sm" onClick={() => ask("new")}>
            <Plus /> New token
          </Button>
        ) : null
      }
    >
      {credentials.length === 0 ? (
        <SectionEmpty>{query.isPending ? "Loading…" : "No tokens yet"}</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead>State</TableHead>
              <TableHead className="w-full">Allowed to</TableHead>
              <TableHead>Last used</TableHead>
              <TableHead>Expires</TableHead>
              <TableHead>
                <span className="sr-only">Actions</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {credentials.map((credential) => (
              <TokenRow
                key={credential.id}
                credential={credential}
                canChange={canChange}
                onRotate={() => ask(credential)}
                onRevoke={() => revokeOne(credential.id)}
              />
            ))}
          </TableBody>
        </Table>
      )}
      {error && !asking ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {error}
        </p>
      ) : null}
      {asking === "new" ? (
        <RequestDialog
          kind={gateway.kind}
          title="New token"
          submitLabel="Create token"
          initial={DEFAULT_CREDENTIAL_REQUEST}
          busy={issue.isPending}
          error={error}
          onSubmit={issueNew}
          onClose={() => setAsking(null)}
        />
      ) : null}
      {asking !== null && asking !== "new" ? (
        <RequestDialog
          kind={gateway.kind}
          title="Replace token"
          submitLabel="Replace token"
          initial={valuesFromCommands(asking.allowed_commands)}
          busy={rotate.isPending}
          error={error}
          onSubmit={(body) => rotateOne(asking, body)}
          onClose={() => setAsking(null)}
        />
      ) : null}
    </SectionCard>
  );
}

function TokenRow({
  credential,
  canChange,
  onRotate,
  onRevoke,
}: {
  credential: NetworkGatewayCredential;
  canChange: boolean;
  onRotate: () => void;
  onRevoke: () => Promise<void>;
}) {
  const state = credentialState(credential);
  const names = commandNames(credential.allowed_commands);
  return (
    <TableRow>
      <TableCell className={cn("font-medium", state.text)}>{state.label}</TableCell>
      <TableCell className="max-w-0 min-w-40 truncate" title={names}>
        {names}
      </TableCell>
      <TableCell className="text-muted-foreground">
        {credential.last_used_at ? <TimeAgo iso={credential.last_used_at} /> : "Never"}
      </TableCell>
      <TableCell className="text-muted-foreground">
        <TimeAgo iso={credential.expires_at} />
      </TableCell>
      <TableCell className="py-1.5 text-right">
        {canChange && state.label === "Active" ? (
          <RowActions
            name="this token"
            actions={[
              { label: "Replace", icon: <RefreshCw />, onSelect: onRotate },
              {
                label: "Revoke",
                icon: <Ban />,
                confirm: {
                  title: "Revoke this token?",
                  detail: "A gateway using it is disconnected until it gets a new one.",
                },
                onSelect: onRevoke,
              },
            ]}
          />
        ) : null}
      </TableCell>
    </TableRow>
  );
}
