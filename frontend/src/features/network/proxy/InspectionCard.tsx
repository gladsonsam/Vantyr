import type { ReactNode } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { CopyValue } from "@/components/common/CopyValue";
import { SectionCard } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import type { ProxyInspection, TrustState } from "@/features/network/runtime/types";
import { useSetInspectionMutation } from "@/features/network/runtime/useRuntimeQueries";

const STATE: Record<TrustState, { label: string; tone: string; next?: string }> = {
  not_enabled: { label: "Inspection is off", tone: "text-muted-foreground" },
  pending_trust: {
    label: "Waiting for devices",
    tone: "text-warning",
    next: "It starts once a device installs and trusts the certificate.",
  },
  trusted: { label: "Inspection is on", tone: "text-success" },
  rotating: {
    label: "Certificate changing",
    tone: "text-warning",
    next: "It starts again once devices trust the new certificate.",
  },
  retired: { label: "Inspection is off", tone: "text-muted-foreground" },
};

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-1 px-5 py-3 text-sm">
      <dt className="min-w-0 truncate">{label}</dt>
      <dd className="min-w-0 break-words text-muted-foreground">{children}</dd>
    </div>
  );
}

/**
 * HTTPS inspection is an explicit, reversible opt-in, and turning it on is not the same as it working:
 * devices have to trust the new certificate first, and "trust" is only what they report.
 */
export function InspectionCard({ inspection }: { inspection: ProxyInspection }) {
  const on = inspection.trust === "pending_trust" || inspection.trust === "trusted";
  const skipped = inspection.exceptions.length + inspection.pinnedApps.length;
  return (
    <div className="space-y-6">
      <InspectionState inspection={inspection} on={on} />
      {skipped > 0 ? (
        <SectionCard rows title="Not inspected">
          <dl className="divide-y divide-border/50">
            {inspection.exceptions.map((exception) => (
              <Row key={exception.id} label={exception.host}>
                {exception.scopeLabel}, until <TimeAgo iso={exception.expiresAt} />
              </Row>
            ))}
            {inspection.pinnedApps.map((app) => (
              <div key={app.id} className="px-5 py-3 text-sm" title={app.note}>
                {app.name}
              </div>
            ))}
          </dl>
        </SectionCard>
      ) : null}
    </div>
  );
}

function InspectionState({ inspection, on }: { inspection: ProxyInspection; on: boolean }) {
  const toggle = useSetInspectionMutation();
  const state = STATE[inspection.trust];
  const refused = toggle.data?.state === "unavailable" ? toggle.data.reason : null;
  const problem = toggle.isError ? "Couldn’t change HTTPS inspection." : refused;
  return (
    <SectionCard
      rows
      label="HTTPS inspection"
      title={<span className={state.tone}>{state.label}</span>}
      help="Lets Vantyr see and filter pages inside secure sites. Every device has to trust your home certificate, and some apps, like banking, stop working."
      action={
        <Button
          variant={on ? "outline" : "default"}
          size="sm"
          disabled={toggle.isPending}
          onClick={() => toggle.mutate(!on)}
        >
          {toggle.isPending ? <Spinner /> : null}
          {on ? "Turn off" : "Turn on"}
        </Button>
      }
    >
      {problem ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {problem}
        </p>
      ) : null}
      {state.next ? <p className="px-5 py-3 text-sm">{state.next}</p> : null}
      {on || inspection.caFingerprint ? (
        <dl className="divide-y divide-border/50">
          <Row label="Devices that trust it">
            {inspection.trustingDevices} of {inspection.totalDevices}
          </Row>
          {inspection.caNotAfter ? (
            <Row label="Certificate expires">
              <TimeAgo iso={inspection.caNotAfter} />
            </Row>
          ) : null}
          {inspection.caFingerprint ? (
            <Row label="Certificate fingerprint">
              <CopyValue
                text={inspection.caFingerprint}
                label="certificate fingerprint"
                className="break-all"
              />
            </Row>
          ) : null}
        </dl>
      ) : (
        <p className="px-5 py-3 text-sm text-muted-foreground">
          Secure sites are allowed or blocked by name only.
        </p>
      )}
    </SectionCard>
  );
}
