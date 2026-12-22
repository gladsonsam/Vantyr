import { useId, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { z } from "zod";
import { Check, Download, ExternalLink, ShieldCheck, Smartphone } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { AuthLayout } from "@/features/auth/AuthLayout";

const tokenPattern = /^[A-Za-z0-9_-]{43}$/;
const handoffSchema = z
  .object({
    import_url: z.string().max(4096),
    credential_id: z.uuid(),
    secret: z.string().regex(tokenPattern),
    continuation_token: z.string().regex(tokenPattern),
    certificate_der_base64: z
      .string()
      .max(65536)
      .regex(/^[A-Za-z0-9+/=]+$/),
    apple_profile: z.string().max(131072),
    certificate_fingerprint: z.string().max(128),
    certificate_subject: z.string().max(512),
    mode: z.enum(["manual_home", "home_wifi"]),
    home_wifi: z
      .object({
        label: z.string().max(512),
        wifi_ssids: z.array(z.string().min(1).max(32)).min(1).max(32),
      })
      .nullable()
      .optional(),
    coverage: z.literal("unverified"),
  })
  .refine(
    (value) => value.mode !== "home_wifi" || value.home_wifi != null,
    "Home Wi-Fi information is missing",
  );
type Handoff = z.infer<typeof handoffSchema>;
const statusSchema = z.object({
  last_proxy_at: z.string().nullable(),
  last_inspected_at: z.string().nullable(),
});

/** Requests omit dashboard cookies. Capability secrets never enter query keys or persistent storage. */
async function deviceRequest(path: "setup" | "status", init: RequestInit) {
  const response = await fetch(`/device/network/web-protection/${path}`, {
    ...init,
    signal: init.signal
      ? AbortSignal.any([init.signal, AbortSignal.timeout(15000)])
      : AbortSignal.timeout(15000),
    credentials: "omit",
    cache: "no-store",
    referrerPolicy: "no-referrer",
  });
  if (!response.ok) {
    if (response.status === 401)
      throw new Error("This setup has expired or was removed. Ask a parent for a new setup link.");
    if (response.status === 429) throw new Error("Please wait a moment, then try again.");
    throw new Error("Couldn’t reach web protection. Check your home Wi-Fi and try again.");
  }
  return response.json() as Promise<unknown>;
}

function readToken() {
  const token = window.location.hash.slice(1);
  return tokenPattern.test(token) ? token : "";
}

export function PhoneSetupPage() {
  const [token, setToken] = useState(readToken);
  const [phone, setPhone] = useState<"apple" | "android">(() =>
    /Android/i.test(navigator.userAgent) ? "android" : "apple",
  );
  const [handoff, setHandoff] = useState<Handoff | null>(null);
  const [pending, setPending] = useState(false);
  const [actionError, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [step, setStep] = useState<"certificate" | "connection" | "check">("certificate");

  const requestId = useId();
  const preview = useQuery({
    queryKey: ["phone-setup", requestId, retry],
    queryFn: async ({ signal }) => {
      const body = await deviceRequest("setup", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ token }),
        signal,
      });
      const parsed = z.object({ ready: z.boolean() }).safeParse(body);
      if (!parsed.success)
        throw new Error("The app could not read this setup. Ask a parent to check for updates.");
      return parsed.data;
    },
    enabled: Boolean(token) && !handoff && import.meta.env.VITE_VANTYR_DEMO_MODE !== "true",
    retry: false,
    gcTime: 0,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    refetchInterval: (query) =>
      !query.state.error && query.state.data?.ready === false ? 5000 : false,
  });
  const ready = preview.data?.ready ?? false;
  const error = actionError || (preview.error instanceof Error ? preview.error.message : "");

  async function continueSetup() {
    setPending(true);
    setError("");
    try {
      const parsed = handoffSchema.safeParse(
        await deviceRequest("setup", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ token, consume: true }),
        }),
      );
      if (!parsed.success)
        throw new Error("The app could not read this setup. Ask a parent to check for updates.");
      const value = parsed.data;
      const link = new URL(value.import_url);
      const remote = new URL(link.searchParams.get("url") ?? "");
      if (
        link.protocol !== "sing-box:" ||
        link.hostname !== "import-remote-profile" ||
        remote.protocol !== "https:" ||
        remote.origin !== window.location.origin ||
        remote.pathname !== "/device/network/web-protection/profile" ||
        remote.username !== value.credential_id ||
        remote.password !== value.secret ||
        remote.search ||
        remote.hash
      )
        throw new Error(
          "The connection address did not match this Vantyr app. Ask a parent to check its secure address.",
        );
      // An app/Settings switch may reload Safari. Keep only the rotating,
      // short-lived capability in the fragment, never the device credential.
      window.history.replaceState(
        null,
        "",
        `${window.location.pathname}#${value.continuation_token}`,
      );
      setToken(value.continuation_token);
      setHandoff(value);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Couldn’t prepare this phone.");
    } finally {
      setPending(false);
    }
  }

  return (
    <AuthLayout subtitle="Set up this phone">
      <div className="space-y-6">
        <div className="flex gap-2" role="group" aria-label="Phone type">
          <Button
            className="flex-1"
            variant={phone === "apple" ? "default" : "outline"}
            aria-pressed={phone === "apple"}
            onClick={() => setPhone("apple")}
          >
            iPhone / iPad
          </Button>
          <Button
            className="flex-1"
            variant={phone === "android" ? "default" : "outline"}
            aria-pressed={phone === "android"}
            onClick={() => setPhone("android")}
          >
            Android
          </Button>
        </div>
        {!token || import.meta.env.VITE_VANTYR_DEMO_MODE === "true" ? (
          <p className="text-sm">
            Open the private setup link from a parent’s Network → Web protection page.
          </p>
        ) : !handoff ? (
          <PhoneSetupIntroduction
            ready={ready}
            pending={pending}
            continueSetup={continueSetup}
            error={error}
          />
        ) : (
          <PhoneSetupSteps step={step} setStep={setStep} phone={phone} handoff={handoff} />
        )}
        {error ? (
          <div className="space-y-3">
            <p role="alert" className="text-sm text-destructive">
              {error}
            </p>
            {!handoff ? (
              <Button
                variant="outline"
                onClick={() => {
                  setError("");
                  setRetry((value) => value + 1);
                }}
              >
                Try again
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>
    </AuthLayout>
  );
}

function CertificateStep({
  phone,
  handoff,
  onNext,
}: {
  phone: "apple" | "android";
  handoff: Handoff;
  onNext: () => void;
}) {
  return (
    <section className="space-y-4">
      <ShieldCheck className="size-7 text-primary" aria-hidden="true" />
      <h2 className="text-lg font-medium">Approve your home certificate</h2>
      <p className="text-sm text-muted-foreground">
        This lets your Vantyr home read supported HTTPS traffic. Install it only on a device you own
        or manage.
      </p>
      <form
        action="/device/network/web-protection/certificate"
        method="post"
        target="_blank"
        rel="noopener noreferrer"
      >
        <input type="hidden" name="token" value={handoff.continuation_token} />
        <input type="hidden" name="format" value={phone} />
        <Button type="submit" className="w-full">
          <Download aria-hidden="true" />
          Download certificate
        </Button>
      </form>
      {phone === "apple" ? (
        <ol className="list-decimal space-y-2 pl-5 text-sm">
          <li>
            In Settings, open <strong>Profile Downloaded</strong> and install Vantyr.
          </li>
          <li>
            Open <strong>General → About → Certificate Trust Settings</strong>. Enable full trust
            for Vantyr Home.
          </li>
        </ol>
      ) : (
        <p className="text-sm">
          In Settings, search for <strong>Install a certificate</strong>, choose{" "}
          <strong>CA certificate</strong> and select Vantyr Home. Menu names vary by phone.
        </p>
      )}
      <details className="text-sm">
        <summary className="cursor-pointer text-muted-foreground">
          Certificate details & removal
        </summary>
        <div className="mt-3 space-y-2">
          <p className="break-words">{handoff.certificate_subject}</p>
          <p className="break-all tabular-nums text-xs">{handoff.certificate_fingerprint}</p>
          <p className="text-muted-foreground">
            To remove it, delete the Vantyr profile in Apple’s VPN & Device Management settings, or
            Vantyr Home from Android’s user credentials. Remove the connection in the connection app
            too.
          </p>
        </div>
      </details>
      <Button variant="outline" className="w-full" onClick={onNext}>
        Next: connect
      </Button>
    </section>
  );
}

function ConnectionStep({
  phone,
  handoff,
  onNext,
}: {
  phone: "apple" | "android";
  handoff: Handoff;
  onNext: () => void;
}) {
  return (
    <section className="space-y-4">
      <h2 className="text-lg font-medium">Connect on home Wi-Fi</h2>
      <p className="text-sm text-muted-foreground">
        Install sing-box, then add your private Vantyr connection. Accept the phone’s VPN prompt and
        turn the connection on.
      </p>
      <a
        href={`https://sing-box.sagernet.org/clients/${phone === "apple" ? "apple" : "android"}/`}
        target="_blank"
        rel="noopener noreferrer"
        className="inline-flex items-center gap-2 text-sm font-medium text-primary underline-offset-4 hover:underline"
      >
        Get the connection app
        <ExternalLink className="size-4" aria-hidden="true" />
      </a>
      <Button
        className="w-full"
        onClick={() => {
          window.location.href = handoff.import_url;
        }}
      >
        Add Vantyr connection
      </Button>
      <p className="text-sm text-muted-foreground">
        {handoff.mode === "home_wifi"
          ? "Keep the connection on. Allow Wi-Fi access in the app so it can recognize Home automatically."
          : "Keep this connection on at home. Turn it off when you leave."}
      </p>
      <Button variant="outline" className="w-full" onClick={onNext}>
        Next: check browsing
      </Button>
    </section>
  );
}

function BrowsingCheck({ handoff }: { handoff: Handoff }) {
  const requestId = useId();
  const [attempt, setAttempt] = useState({ id: 0, deadline: 0 });
  const query = useQuery({
    queryKey: ["phone-browsing-check", requestId, attempt.id],
    queryFn: async ({ signal }) => {
      const result = statusSchema.parse(
        await deviceRequest("status", {
          headers: { Authorization: `Basic ${btoa(`${handoff.credential_id}:${handoff.secret}`)}` },
          signal,
        }),
      );
      return { result, checkedAt: Date.now() };
    },
    enabled: attempt.id > 0,
    retry: false,
    gcTime: 0,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    refetchInterval: (current) =>
      current.state.error ||
      current.state.data?.result.last_inspected_at ||
      (current.state.data?.checkedAt ?? 0) >= attempt.deadline
        ? false
        : 5000,
  });
  const result = query.data?.result;
  const checking =
    attempt.id > 0 &&
    !query.isError &&
    !result?.last_inspected_at &&
    (query.data?.checkedAt ?? 0) < attempt.deadline;
  const error = query.error instanceof Error ? query.error.message : "";
  const inspected =
    result?.last_inspected_at && Number.isFinite(Date.parse(result.last_inspected_at));
  return (
    <section className="space-y-4">
      <h2 className="text-lg font-medium">Check browsing</h2>
      <p className="text-sm text-muted-foreground">
        Open a website through the connection, then return here.
      </p>
      <Button
        className="w-full"
        onClick={() => {
          window.open("https://example.org", "_blank", "noopener,noreferrer");
          setAttempt((current) => ({ id: current.id + 1, deadline: Date.now() + 120000 }));
        }}
      >
        <ExternalLink aria-hidden="true" />
        Open a test website
      </Button>
      <div role="status" className="flex items-center gap-2 text-sm">
        {inspected ? (
          <>
            <Check className="size-5 text-success" aria-hidden="true" />
            HTTPS traffic seen
          </>
        ) : checking ? (
          <>
            <Spinner />
            Waiting for website traffic…
          </>
        ) : result?.last_proxy_at ? (
          "Connection seen; HTTPS inspection not yet seen."
        ) : (
          "Not checked yet"
        )}
      </div>
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
      <details className="text-sm">
        <summary className="cursor-pointer text-muted-foreground">If a website won’t open</summary>
        <p className="mt-3 text-muted-foreground">
          Check home Wi-Fi, turn the Vantyr connection on, and confirm certificate trust. Some apps
          refuse user-installed certificates. This check confirms observed requests, not every app
          or website.
        </p>
      </details>
    </section>
  );
}

function PhoneSetupSteps({
  step,
  setStep,
  phone,
  handoff,
}: {
  step: "connection" | "check" | "certificate";
  setStep: import("react").Dispatch<
    import("react").SetStateAction<"connection" | "check" | "certificate">
  >;
  phone: "apple" | "android";
  handoff: {
    import_url: string;
    credential_id: string;
    secret: string;
    continuation_token: string;
    certificate_der_base64: string;
    apple_profile: string;
    certificate_fingerprint: string;
    certificate_subject: string;
    mode: "manual_home" | "home_wifi";
    coverage: "unverified";
    home_wifi?: { label: string; wifi_ssids: string[] } | null | undefined;
  };
}) {
  return (
    <>
      <ol aria-label="Setup progress" className="flex gap-2 text-xs text-muted-foreground">
        {(["certificate", "connection", "check"] as const).map((item, index) => (
          <li key={item} className="flex-1">
            <button
              type="button"
              aria-current={step === item ? "step" : undefined}
              onClick={() => setStep(item)}
              className={`w-full border-b-2 pb-2 text-left ${step === item ? "border-primary font-medium text-foreground" : "border-border hover:text-foreground"}`}
            >
              {index + 1}.{" "}
              {item === "certificate" ? "Approve" : item === "connection" ? "Connect" : "Check"}
            </button>
          </li>
        ))}
      </ol>
      {step === "certificate" ? (
        <CertificateStep phone={phone} handoff={handoff} onNext={() => setStep("connection")} />
      ) : step === "connection" ? (
        <ConnectionStep phone={phone} handoff={handoff} onNext={() => setStep("check")} />
      ) : (
        <BrowsingCheck handoff={handoff} />
      )}
    </>
  );
}

function PhoneSetupIntroduction({
  ready,
  pending,
  continueSetup,
  error,
}: {
  ready: boolean;
  pending: boolean;
  continueSetup: () => Promise<void>;
  error: string;
}) {
  return (
    <>
      <div className="space-y-3">
        <Smartphone className="size-7 text-primary" aria-hidden="true" />
        <h2 className="text-lg font-medium">Web protection at home</h2>
        <p className="text-sm text-muted-foreground">
          Vantyr can read supported website traffic to filter it. You choose whether to install and
          trust your home certificate.
        </p>
      </div>
      <Button className="w-full" disabled={!ready || pending} onClick={() => void continueSetup()}>
        {pending || (!ready && !error) ? <Spinner /> : null}
        {ready ? "Continue" : "Preparing connection…"}
      </Button>
    </>
  );
}
