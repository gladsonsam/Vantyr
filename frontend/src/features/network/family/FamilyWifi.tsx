import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { Check, Wifi } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

const entrySchema = z.object({
  device_id: z.uuid(),
  label: z.string().max(480),
  guest_access_authorized: z.boolean(),
  access_minutes: z.literal(60),
});
const previewSchema = z.object({
  plan_id: z.uuid(),
  revision: z.number().int().positive(),
  device_id: z.uuid(),
  label: z.string().max(480),
  minutes: z.literal(60),
  expires_at: z.iso.datetime({ offset: true }),
});
const resultSchema = z.object({
  operation: z.object({
    state: z.enum(["running", "uncertain", "rejected", "applied_verified", "already_applied"]),
  }),
});
type Entry = z.infer<typeof entrySchema>;
const requestOptions = {
  credentials: "same-origin",
  cache: "no-store",
  referrerPolicy: "no-referrer",
} as const;

/** Confirms access for the assigned phone, never identifies the browser by IP. */
export function FamilyWifi({ csrf, expected }: { csrf: string; expected: boolean }) {
  const queryClient = useQueryClient();
  const [connecting, setConnecting] = useState(false);
  const [finished, setFinished] = useState(false);
  const [actionError, setError] = useState("");
  const query = useQuery({
    queryKey: ["family", "wifi", expected],
    queryFn: async ({ signal }): Promise<Entry | null> => {
      const response = await fetch("/api/family/wifi", {
        ...requestOptions,
        signal: AbortSignal.any([signal, AbortSignal.timeout(30000)]),
      });
      if (!response.ok) {
        if (!expected && [401, 404, 409].includes(response.status)) return null;
        throw new Error("entry unavailable");
      }
      return entrySchema.parse(await response.json());
    },
    retry: false,
    gcTime: 0,
    refetchOnWindowFocus: false,
  });
  const entry = query.data;
  const loading = query.isPending;
  const error =
    actionError ||
    (expected && query.isError
      ? "Reconnect to Home Wi-Fi, or ask a parent to check your phone’s assignment."
      : "");
  async function connect() {
    if (!entry || connecting || finished) return;
    setConnecting(true);
    setError("");
    let sent = false;
    try {
      const headers = { "Content-Type": "application/json", "X-CSRF-Token": csrf };
      const prepared = await fetch("/api/family/wifi/preview", {
        ...requestOptions,
        method: "POST",
        headers,
        signal: AbortSignal.timeout(60000),
      });
      if (!prepared.ok) throw new Error("preview unavailable");
      const preview = previewSchema.parse(await prepared.json());
      if (
        preview.device_id !== entry.device_id ||
        preview.label !== entry.label ||
        preview.minutes !== entry.access_minutes ||
        Date.parse(preview.expires_at) <= Date.now()
      )
        throw new Error("preview changed");
      sent = true;
      const response = await fetch("/api/family/wifi/connect", {
        ...requestOptions,
        method: "POST",
        headers,
        signal: AbortSignal.timeout(90000),
        body: JSON.stringify({
          plan_id: preview.plan_id,
          expected_revision: preview.revision,
          request_id: crypto.randomUUID(),
          approved: true,
        }),
      });
      // No retry after sending: the router may have changed even if the HTTP
      // response is lost. A parent checks the durable attempt before recovery.
      setFinished(true);
      if (!response.ok) throw new Error("access unconfirmed");
      const result = resultSchema.parse(await response.json());
      if (!["applied_verified", "already_applied"].includes(result.operation.state))
        throw new Error("access unconfirmed");
      queryClient.setQueryData(["family", "wifi", expected], {
        ...entry,
        guest_access_authorized: true,
      });
    } catch {
      setError(
        sent
          ? "Couldn’t confirm Wi-Fi access. Ask a parent to check this attempt before trying again."
          : "Ask a parent to finish Home Wi-Fi setup, then try again.",
      );
      setFinished(sent);
    } finally {
      setConnecting(false);
    }
  }
  if (!entry && !expected && !error) return null;
  return (
    <section
      aria-labelledby="family-wifi-heading"
      className="space-y-3 border-t border-border pt-5 text-left"
    >
      <div className="flex items-center gap-2">
        <Wifi className="size-5 text-muted-foreground" aria-hidden="true" />
        <h2 id="family-wifi-heading" className="font-medium">
          Home Wi-Fi
        </h2>
      </div>
      {loading ? (
        <div role="status" className="flex items-center gap-2 text-sm">
          <Spinner />
          <span>Checking Wi-Fi</span>
        </div>
      ) : entry ? (
        <WifiConnectionDetails
          entry={entry}
          connecting={connecting}
          finished={finished}
          connect={connect}
        />
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
    </section>
  );
}

function WifiConnectionDetails({
  entry,
  connecting,
  finished,
  connect,
}: {
  entry: { device_id: string; label: string; guest_access_authorized: boolean; access_minutes: 60 };
  connecting: boolean;
  finished: boolean;
  connect: () => Promise<void>;
}) {
  return (
    <>
      <p className="break-words text-sm font-medium">{entry.label}</p>
      {entry.guest_access_authorized ? (
        <p role="status" className="flex items-center gap-2 text-sm">
          <Check className="size-4 text-primary" aria-hidden="true" />
          Wi-Fi access allowed
        </p>
      ) : (
        <Button className="w-full" disabled={connecting || finished} onClick={() => void connect()}>
          {connecting ? <Spinner /> : <Wifi className="size-4" aria-hidden="true" />}
          {connecting ? "Connecting…" : "Connect for 60 minutes"}
        </Button>
      )}
    </>
  );
}
