import { useState, type FormEvent } from "react";
import { useNavigate } from "react-router-dom";
import { Button } from "@vantyr/ui/components/button";
import { Field, FieldLabel } from "@vantyr/ui/components/field";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { AuthLayout } from "./AuthLayout";

export function FirstRunPage({
  nonce,
  onLoginSuccess,
}: {
  nonce: string;
  onLoginSuccess: () => void;
}) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState(false);
  const navigate = useNavigate();
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      // A successful create is not repeated if ordinary login needs a retry.
      if (!created) {
        await api.setupAccount(username, password, nonce);
        setCreated(true);
      }
      await api.login(username, password);
      try {
        await api.networkBootstrap({
          name: "Home",
          timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        });
      } catch {
        /* The existing Set up my home action remains the recovery path. */
      }
      setPassword("");
      onLoginSuccess();
      navigate("/network", { replace: true });
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  };
  return (
    <AuthLayout subtitle="Create your parent account">
      <form onSubmit={(event) => void submit(event)} className="space-y-5" aria-busy={busy}>
        <Field>
          <FieldLabel htmlFor="setup-name">Username</FieldLabel>
          <Input
            id="setup-name"
            value={username}
            onChange={(event) => setUsername(event.target.value)}
            maxLength={128}
            autoComplete="username"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            autoFocus
            required
            readOnly={busy || created}
          />
        </Field>
        <Field>
          <FieldLabel htmlFor="setup-password">Password</FieldLabel>
          <Input
            id="setup-password"
            type="password"
            value={password}
            onChange={(event) => setPassword(event.target.value)}
            minLength={12}
            maxLength={1024}
            autoComplete="new-password"
            required
            readOnly={busy}
          />
          <p className="text-xs text-muted-foreground">At least 12 characters</p>
        </Field>
        {error ? (
          <p role="alert" className="text-sm text-destructive">
            {error}
          </p>
        ) : null}
        <Button
          type="submit"
          className="w-full"
          disabled={busy || !nonce || !username.trim() || [...password].length < 12}
        >
          {busy ? <Spinner /> : null}
          {busy ? "Setting up…" : "Get started"}
        </Button>
      </form>
    </AuthLayout>
  );
}
