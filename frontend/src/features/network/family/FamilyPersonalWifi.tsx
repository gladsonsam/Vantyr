import { useEffect, useState } from "react";
import { z } from "zod";
import { Download, KeyRound, RefreshCw } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";

const configuration = z.object({
  configured: z.literal(true),
  wifi_label: z.string().min(1).max(32).nullable().optional(),
  server_name: z.string().min(1).max(253),
  certificate_url: z.string().regex(/^\/api\/family\/[0-9a-f-]{36}\/personal-wifi\/certificate$/),
  phone_verification: z.literal("pending"),
});
/** Downloading a public certificate never marks OS trust or connection verified. */
export function FamilyPersonalWifi() {
  const [error, setError] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [config, setConfig] = useState<z.infer<typeof configuration> | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    void (async () => {
      try {
        const response = await fetch("/api/family/personal-wifi", {
          credentials: "same-origin",
          cache: "no-store",
          referrerPolicy: "no-referrer",
          signal: AbortSignal.any([controller.signal, AbortSignal.timeout(15000)]),
        });
        if ([404, 409].includes(response.status)) return;
        if (!response.ok) throw new Error("Personal Wi-Fi unavailable");
        const value = configuration.parse(await response.json());
        if (!controller.signal.aborted) {
          setConfig(value);
          setError(false);
        }
      } catch {
        if (!controller.signal.aborted) setError(true);
      }
    })();
    return () => controller.abort();
  }, [refresh]);
  if (!config)
    return error ? (
      <div className="space-y-2 text-left">
        <p role="alert" className="text-sm text-destructive">
          Couldn’t check personal Wi-Fi setup.
        </p>
        <Button variant="outline" onClick={() => setRefresh((value) => value + 1)}>
          <RefreshCw className="size-4" aria-hidden="true" />
          Try again
        </Button>
      </div>
    ) : null;
  return (
    <section
      aria-labelledby="personal-wifi-heading"
      className="space-y-3 border-t border-border pt-5 text-left"
    >
      <h2 id="personal-wifi-heading" className="flex items-center gap-2 font-medium">
        <KeyRound className="size-5 text-muted-foreground" aria-hidden="true" />
        Personal Wi-Fi setup
      </h2>
      <p className="text-sm">
        Prepare this phone before joining {config.wifi_label ?? "Home Wi-Fi"} with your account.
      </p>
      <Button
        variant="outline"
        render={<a href={config.certificate_url} download="Vantyr-WiFi.crt" />}
      >
        <Download className="size-4" aria-hidden="true" />
        Download Wi-Fi certificate
      </Button>
      <details className="text-sm" open>
        <summary className="cursor-pointer text-muted-foreground">Install on Android</summary>
        <ol className="mt-3 list-decimal space-y-3 pl-5">
          <li>
            In Android settings, install the downloaded certificate as a{" "}
            <strong>Wi-Fi certificate</strong>. Select <strong>Vantyr-WiFi.crt</strong>.
          </li>
          <li>
            Choose {config.wifi_label ?? "Home Wi-Fi"}. Use your account username and password.
          </li>
          <li>
            Choose <strong>TTLS</strong>, then <strong>PAP</strong>, and the installed Wi-Fi
            certificate. Set the domain to{" "}
            <strong className="break-all">{config.server_name}</strong>. Keep certificate validation
            on.
          </li>
        </ol>
      </details>
      <a
        className="inline-block text-sm underline underline-offset-4"
        href="#family-devices-heading"
      >
        Continue to web protection
      </a>
    </section>
  );
}
