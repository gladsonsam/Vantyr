import { Check, ScanEye } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { CopyValue } from "@/components/common/CopyValue";
import { HelpTip } from "@/components/common/HelpTip";
import { SettingsCardBody, SettingsSection } from "@/features/network/components/SettingsSection";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useSetInspectionMutation } from "@/features/network/runtime/useRuntimeQueries";
import type { ProxyInspection, TrustState } from "@/features/network/runtime/types";
import { cn } from "@/lib/utils";

/** How far along the three steps each state is: 0 = none done, 3 = all done. */
const DONE: Record<TrustState, number> = {
  not_enabled: 0,
  pending_trust: 1,
  trusted: 3,
  rotating: 1,
  retired: 0,
};

const HEADLINE: Record<TrustState, { title: string; tone: string; detail: string }> = {
  not_enabled: {
    title: "Off",
    tone: "text-muted-foreground",
    detail: "The proxy does not read encrypted traffic.",
  },
  pending_trust: {
    title: "Waiting for devices",
    tone: "text-warning",
    detail: "Turned on, but nothing is inspected until devices trust the certificate.",
  },
  trusted: {
    title: "On",
    tone: "text-success",
    detail: "Devices that report trusting the certificate are inspected.",
  },
  rotating: {
    title: "Certificate changing",
    tone: "text-warning",
    detail: "Devices need to trust the new certificate before inspection resumes.",
  },
  retired: {
    title: "Off",
    tone: "text-muted-foreground",
    detail: "The previous certificate was retired. Turn inspection on to create a new one.",
  },
};

function Step({
  n,
  done,
  title,
  children,
}: {
  n: number;
  done: boolean;
  title: string;
  children?: React.ReactNode;
}) {
  return (
    <li className="flex gap-3">
      <span
        className={cn(
          "mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-full border text-[11px] font-medium",
          done
            ? "border-primary bg-primary text-primary-foreground"
            : "border-border text-muted-foreground",
        )}
        aria-hidden="true"
      >
        {done ? <Check className="size-3" /> : n}
      </span>
      <div className="min-w-0 space-y-1">
        <p className={cn("text-sm font-medium", !done && "text-muted-foreground")}>
          {title}
          <span className="sr-only">{done ? " (done)" : " (not done)"}</span>
        </p>
        {children ? <div className="text-[0.8125rem] text-muted-foreground">{children}</div> : null}
      </div>
    </li>
  );
}

/**
 * HTTPS inspection is an explicit, reversible opt-in, and turning it on is not the same as it working:
 * devices have to trust the new certificate authority first, and "trust" is only what they report.
 */
export function InspectionCard({ inspection }: { inspection: ProxyInspection }) {
  const toggle = useSetInspectionMutation();
  const done = DONE[inspection.trust];
  const head = HEADLINE[inspection.trust];
  const on = inspection.trust === "pending_trust" || inspection.trust === "trusted";
  const failed =
    toggle.isError || (toggle.data?.state === "unavailable" ? toggle.data.reason : null);
  return (
    <SettingsSection
      title="HTTPS inspection"
      icon={<ScanEye />}
      action={
        <HelpTip label="About HTTPS inspection">
          Lets the proxy read encrypted web traffic so it can filter it. Every device must trust a
          certificate authority that only this server holds, and the private key never leaves the
          server. Apps that pin their own certificates stop working. Inspection speaks HTTP/1.1
          only. A device that opens a CONNECT tunnel carries its own TLS, which is not inspected.
        </HelpTip>
      }
    >
      <SettingsCardBody className="space-y-6">
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <p className={cn("text-base font-semibold", head.tone)}>{head.title}</p>
            <p className="text-sm text-muted-foreground">{head.detail}</p>
          </div>
          <Button
            variant={on ? "outline" : "default"}
            disabled={toggle.isPending}
            onClick={() => toggle.mutate(!on)}
          >
            {toggle.isPending ? <Spinner /> : null}
            {on ? "Turn off" : "Turn on"}
          </Button>
        </div>
        {failed ? (
          <p role="alert" className="text-sm text-destructive">
            {typeof failed === "string" ? failed : "Couldn’t change HTTPS inspection."}
          </p>
        ) : null}

        <ol className="space-y-4">
          <Step n={1} done={done >= 1} title="Create the certificate authority">
            {inspection.caFingerprint ? (
              <div className="space-y-1">
                <CopyValue text={inspection.caFingerprint} label="Fingerprint" mono />
                <span>
                  Valid until <TimeAgo iso={inspection.caNotAfter} />
                </span>
              </div>
            ) : (
              "Created when you turn inspection on. It is unique to this server."
            )}
          </Step>
          <Step n={2} done={done >= 3} title="Devices trust it">
            {on || inspection.totalDevices > 0
              ? `${inspection.trustingDevices} of ${inspection.totalDevices} devices report trusting it. This is what they report; the server does not check.`
              : "Each device must install and trust the certificate."}
          </Step>
          <Step n={3} done={done >= 3} title="Trusting devices are inspected" />
        </ol>

        <div className="space-y-2">
          <h4 className="flex items-center gap-1.5 text-sm font-medium">
            Not inspected
            <HelpTip label="About exceptions">
              An exception is one exact host and port that is not inspected, and it expires after at
              most 7 days. Adding exceptions is not available on this server yet.
            </HelpTip>
          </h4>
          {inspection.exceptions.length === 0 && inspection.pinnedApps.length === 0 ? (
            <p className="text-sm text-muted-foreground">No exceptions.</p>
          ) : (
            <ul className="divide-y divide-border/50 rounded-lg border border-border/60">
              {inspection.exceptions.map((exception) => (
                <li
                  key={exception.id}
                  className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-sm"
                >
                  <span>
                    <span className="font-mono text-[0.8125rem]">{exception.host}</span>
                    <span className="text-muted-foreground"> / {exception.scopeLabel}</span>
                  </span>
                  <span className="text-[0.8125rem] text-muted-foreground">
                    expires <TimeAgo iso={exception.expiresAt} />
                  </span>
                </li>
              ))}
              {inspection.pinnedApps.map((app) => (
                <li key={app.id} className="px-4 py-2.5 text-sm">
                  <span className="font-medium">{app.name}</span>
                  <span className="text-muted-foreground"> / {app.note}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      </SettingsCardBody>
    </SettingsSection>
  );
}
