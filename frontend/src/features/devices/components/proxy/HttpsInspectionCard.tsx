import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Button } from "@vantyr/ui/components/button";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { useProxyQuery } from "@/features/network/runtime/useRuntimeQueries";
import type { TrustState } from "@/features/network/runtime/types";
import { cn } from "@/lib/utils";

const TRUST: Record<TrustState, { label: string; tone?: string }> = {
  not_enabled: { label: "Not set up" },
  pending_trust: { label: "Waiting for devices", tone: "text-warning" },
  trusted: { label: "Trusted" },
  rotating: { label: "Being replaced", tone: "text-warning" },
  retired: { label: "Retired" },
};

function Row({ label, tone, children }: { label: string; tone?: string; children: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-4 px-5 py-3 text-sm">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className={cn("min-w-0 truncate text-right font-medium tabular-nums", tone)}>
        {children}
      </dd>
    </div>
  );
}

/** Whether the proxy may look inside HTTPS, who trusts its certificate, and what is skipped here. */
export function HttpsInspectionCard({ label }: { label: string }) {
  const query = useProxyQuery();
  if (query.isPending) return null;
  if (query.isError)
    return (
      <LoadFailedCard
        message="Couldn’t load HTTPS inspection"
        onRetry={() => void query.refetch()}
      />
    );
  if (query.data.state === "unavailable") return null;
  const inspection = query.data.data.inspection;
  if (inspection.state === "unavailable") return null;
  const info = inspection.data;
  const trust = TRUST[info.trust];
  const exceptions = info.exceptions.filter((e) => e.scopeLabel === label);
  return (
    <SectionCard
      rows
      title="HTTPS inspection"
      action={
        <Button
          variant="ghost"
          size="sm"
          nativeButton={false}
          render={<Link to="/proxy/inspection" />}
        >
          Settings
        </Button>
      }
    >
      {info.enabled ? (
        <dl className="divide-y divide-border/50">
          <Row label="Certificate" tone={trust.tone}>
            {trust.label}
          </Row>
          <Row label="Devices trusting it">
            {info.trustingDevices} of {info.totalDevices}
          </Row>
          {exceptions.map((exception) => (
            <Row key={exception.host} label="Skipped here">
              {exception.host}
              <span className="ml-2 font-normal text-muted-foreground">
                until <TimeAgo iso={exception.expiresAt} />
              </span>
            </Row>
          ))}
          {info.pinnedApps.length > 0 ? (
            <Row label="Skipped apps">{info.pinnedApps.map((a) => a.name).join(", ")}</Row>
          ) : null}
        </dl>
      ) : (
        <SectionEmpty>Off</SectionEmpty>
      )}
    </SectionCard>
  );
}
