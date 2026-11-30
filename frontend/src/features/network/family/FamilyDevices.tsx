import { useEffect, useState } from "react";
import { z } from "zod";
import { RefreshCw, Smartphone } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

const devicesSchema = z.object({
  devices: z
    .array(
      z.object({ device_id: z.uuid(), label: z.string().max(480), existing_setup: z.boolean() }),
    )
    .max(128),
  truncated: z.boolean(),
  setup_available: z.boolean(),
});
type Devices = z.infer<typeof devicesSchema>;
const setupSchema = z.object({ setup_url: z.url().max(4096) });

/** Lists only the active personal-phone assignments approved by a parent. */
export function FamilyDevices({ csrf }: { csrf: string }) {
  const [devices, setDevices] = useState<Devices | null>(null);
  const [loading, setLoading] = useState(true);
  const [starting, setStarting] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    void (async () => {
      try {
        const response = await fetch("/api/family/devices", {
          credentials: "same-origin",
          cache: "no-store",
          referrerPolicy: "no-referrer",
          signal: controller.signal,
        });
        if (!response.ok) throw new Error("devices unavailable");
        const value = devicesSchema.parse(await response.json());
        if (!controller.signal.aborted) setDevices(value);
      } catch {
        if (!controller.signal.aborted)
          setError("Couldn’t load your devices. Refresh and try again.");
      } finally {
        if (!controller.signal.aborted) setLoading(false);
      }
    })();
    return () => controller.abort();
  }, [refresh]);
  function reload() {
    setLoading(true);
    setError("");
    setRefresh((n) => n + 1);
  }
  async function begin(device: Devices["devices"][number]) {
    setStarting(device.device_id);
    setError("");
    try {
      const response = await fetch(
        `/api/family/devices/${encodeURIComponent(device.device_id)}/setup`,
        {
          method: "POST",
          credentials: "same-origin",
          cache: "no-store",
          referrerPolicy: "no-referrer",
          headers: { "Content-Type": "application/json", "X-CSRF-Token": csrf },
          body: JSON.stringify({ replace_existing: device.existing_setup }),
          signal: AbortSignal.timeout(15000),
        },
      );
      if (!response.ok) throw new Error("setup unavailable");
      const result = setupSchema.parse(await response.json());
      const url = new URL(result.setup_url);
      if (
        url.origin !== window.location.origin ||
        url.pathname !== "/network/device-setup" ||
        url.search ||
        !/^#[A-Za-z0-9_-]{43}$/.test(url.hash)
      )
        throw new Error("unexpected setup address");
      window.location.assign(url.href);
    } catch {
      setError("Couldn’t start device setup. Refresh and try again.");
      setStarting(null);
    }
  }
  return (
    <section
      aria-labelledby="family-devices-heading"
      className="space-y-3 border-t border-border pt-5 text-left"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 id="family-devices-heading" className="font-medium">
          Your devices
        </h2>
        <Button
          variant="ghost"
          size="icon"
          aria-label="Refresh your devices"
          disabled={loading || starting !== null}
          onClick={reload}
        >
          <RefreshCw className="size-4" aria-hidden="true" />
        </Button>
      </div>
      {loading ? (
        <div role="status" className="flex justify-center py-3">
          <Spinner />
          <span className="sr-only">Loading devices</span>
        </div>
      ) : devices ? (
        <>
          {!devices.setup_available ? (
            <p className="text-sm text-muted-foreground">
              Device setup needs a parent’s attention.
            </p>
          ) : null}
          {devices.devices.length ? (
            <ul className="divide-y divide-border">
              {devices.devices.map((device) => (
                <li key={device.device_id} className="flex flex-wrap items-center gap-3 py-3">
                  <Smartphone
                    className="size-5 shrink-0 text-muted-foreground"
                    aria-hidden="true"
                  />
                  <span className="min-w-0 flex-1 break-words text-sm font-medium">
                    {device.label}
                  </span>
                  <Button
                    variant={device.existing_setup ? "outline" : "default"}
                    disabled={!devices.setup_available || starting !== null}
                    onClick={() => void begin(device)}
                  >
                    {starting === device.device_id ? (
                      <Spinner />
                    ) : device.existing_setup ? (
                      "Replace setup"
                    ) : (
                      "Set up"
                    )}
                  </Button>
                </li>
              ))}
            </ul>
          ) : (
            <p className="text-sm text-muted-foreground">Ask a parent to assign your phone.</p>
          )}
          {devices.devices.some((d) => d.existing_setup) ? (
            <p className="text-xs text-muted-foreground">
              Replacing a setup disconnects its previous connection.
            </p>
          ) : null}
          {devices.truncated ? (
            <p className="text-sm text-muted-foreground">
              More devices are available. Ask a parent to review your assignments.
            </p>
          ) : null}
        </>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
    </section>
  );
}
