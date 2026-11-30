import { useId, useState, type FormEvent } from "react";
import { useMutation } from "@tanstack/react-query";
import { Router } from "lucide-react";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import type { RouterCertificateReview } from "@/api/endpoints/routers";
import { ConsoleCertificate } from "./ConsoleCertificate";
import { api, errorText } from "@/api";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

export function ConnectRouter({ home, connected }: { home: string; connected: () => void }) {
  const id = useId();
  const [address, setAddress] = useState("");
  const [key, setKey] = useState("");
  const [mode, setMode] = useState<"session" | "api_key">("session");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [connectIp, setConnectIp] = useState("");
  const [inspection, setInspection] = useState<RouterCertificateReview>();
  const ready =
    !!address.trim() && (mode === "session" ? !!username.trim() && !!password : !!key.trim());
  const [allowHostname, setAllowHostname] = useState(false);
  const [certificate, setCertificate] = useState<string>();
  const [fileError, setFileError] = useState<string>();
  const connect = useMutation({
    gcTime: 0,
    retry: false,
    mutationFn: async (review?: RouterCertificateReview) => {
      const url = new URL(
        review?.base_url ?? (address.includes("://") ? address : `https://${address}`),
      );
      if (url.protocol !== "https:" || url.username || url.password || url.search || url.hash)
        throw new Error("Use the HTTPS address of your UniFi console.");
      if (mode === "api_key" && url.pathname === "/") url.pathname = "/proxy/network/integration";
      const result = await api.networkRouterConnect(home, {
        label: "Home router",
        base_url: url.href.replace(/\/$/, ""),
        auth_kind: mode,
        ...(mode === "session" ? { username, password } : { api_key: key }),
        ...((review?.connect_ip ?? connectIp.trim())
          ? { connect_ip: review?.connect_ip ?? connectIp.trim() }
          : {}),
        allow_hostname: review ? true : allowHostname,
        ...((review?.requires_approval ? review.certificate_pem : certificate)
          ? {
              trusted_ca_pem: review?.requires_approval ? review.certificate_pem : certificate,
            }
          : {}),
      });
      if (!result.connection?.id) throw new Error("Router setup is unavailable.");
      if (result.sites?.length === 1) {
        try {
          await api.networkRouterSelectSite(home, result.connection.id, {
            expected_revision: result.connection.revision,
            site_ids: [result.sites[0]!.id],
          });
        } catch {
          // The connection is already saved. The location picker provides
          // explicit recovery if automatic single-location selection failed.
        }
      }
      return result;
    },
    onSuccess: () => {
      setKey("");
      setPassword("");
      setCertificate(undefined);
      connected();
    },
  });
  const inspect = useMutation({
    retry: false,
    gcTime: 0,
    mutationFn: async () => {
      const url = new URL(address.includes("://") ? address : `https://${address}`);
      const review = await api.networkRouterCertificate(home, url.href);
      if (
        typeof review.base_url !== "string" ||
        typeof review.usable !== "boolean" ||
        typeof review.requires_approval !== "boolean" ||
        !/^[0-9a-f]{64}$/.test(review.sha256) ||
        typeof review.expires_at !== "string" ||
        typeof review.certificate_pem !== "string"
      ) {
        throw new Error("Router setup is unavailable.");
      }
      return review;
    },
    onSuccess: (review) => {
      setInspection(review);
      if (review.usable && !review.requires_approval) connect.mutate(review);
    },
  });
  const busy = connect.isPending || inspect.isPending;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!ready || busy) return;
    if (certificate) connect.mutate(undefined);
    else inspect.mutate();
  };
  return (
    <form onSubmit={submit} className="max-w-lg space-y-5">
      <div className="flex items-center gap-3">
        <Router className="size-6" aria-hidden="true" />
        <h2 className="text-lg font-medium">Connect UniFi</h2>
      </div>
      <div className="space-y-2">
        <Label htmlFor={`${id}-address`}>Console address</Label>
        <Input
          id={`${id}-address`}
          value={address}
          disabled={busy}
          onChange={(event) => {
            setAddress(event.target.value);
            setInspection(undefined);
            inspect.reset();
            connect.reset();
          }}
          placeholder="192.168.1.1"
          autoComplete="url"
          required
        />
      </div>
      <fieldset className="flex gap-4 text-sm">
        <legend className="sr-only">Sign-in method</legend>
        <label className="flex items-center gap-2">
          <input
            type="radio"
            disabled={busy}
            name={`${id}-mode`}
            checked={mode === "session"}
            onChange={() => {
              setInspection(undefined);
              setMode("session");
              setKey("");
            }}
          />
          UniFi login
        </label>
        <label className="flex items-center gap-2">
          <input
            type="radio"
            disabled={busy}
            name={`${id}-mode`}
            checked={mode === "api_key"}
            onChange={() => {
              setInspection(undefined);
              setMode("api_key");
              setPassword("");
            }}
          />
          API key
        </label>
      </fieldset>
      {mode === "session" ? (
        <>
          <div className="space-y-2">
            <Label htmlFor={`${id}-username`}>UniFi username</Label>
            <Input
              id={`${id}-username`}
              disabled={busy}
              value={username}
              onChange={(event) => setUsername(event.target.value)}
              autoComplete="username"
              required
            />
          </div>
          <div className="space-y-2">
            <Label htmlFor={`${id}-password`}>UniFi password</Label>
            <Input
              id={`${id}-password`}
              disabled={busy}
              value={password}
              onChange={(event) => setPassword(event.target.value)}
              type="password"
              autoComplete="current-password"
              required
            />
          </div>
        </>
      ) : (
        <div className="space-y-2">
          <Label htmlFor={`${id}-key`}>UniFi API key</Label>
          <Input
            id={`${id}-key`}
            disabled={busy}
            value={key}
            onChange={(event) => setKey(event.target.value)}
            type="password"
            autoComplete="off"
            required
          />
        </div>
      )}
      <details className="text-sm">
        <summary className="cursor-pointer text-muted-foreground">Connection options</summary>
        <div className="mt-4 space-y-4">
          <label className="flex items-center gap-2">
            <Checkbox
              disabled={busy}
              checked={allowHostname}
              onCheckedChange={(value) => setAllowHostname(value === true)}
            />
            Allow a console hostname
          </label>
          <div className="space-y-2">
            <Label htmlFor={`${id}-connect-ip`}>Console IP for this hostname</Label>
            <Input
              id={`${id}-connect-ip`}
              disabled={busy}
              value={connectIp}
              onChange={(event) => setConnectIp(event.target.value)}
              placeholder="Optional"
              autoComplete="off"
            />
          </div>
          <div className="space-y-2">
            <Label htmlFor={`${id}-certificate`}>Router certificate, if required</Label>
            <Input
              id={`${id}-certificate`}
              disabled={busy}
              type="file"
              accept=".pem,.crt,.cer"
              onChange={async (event) => {
                const file = event.target.files?.[0];
                setInspection(undefined);
                setCertificate(undefined);
                setFileError(undefined);
                if (!file) return;
                if (file.size > 65536) {
                  setFileError("Choose a certificate smaller than 64 KB.");
                  return;
                }
                try {
                  setCertificate(await file.text());
                } catch {
                  setFileError("The certificate could not be read.");
                }
              }}
            />
          </div>
        </div>
      </details>
      {inspection && (inspection.requires_approval || !inspection.usable) ? (
        <ConsoleCertificate
          review={inspection}
          address={address}
          busy={busy || !ready}
          approve={() => connect.mutate(inspection)}
        />
      ) : null}
      {fileError || connect.isError || inspect.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {fileError ?? errorText(connect.error ?? inspect.error)}
        </p>
      ) : null}
      <Button type="submit" disabled={busy || !ready || !!fileError}>
        {busy ? <Spinner /> : null}
        {certificate ? "Connect" : "Continue"}
      </Button>
    </form>
  );
}
