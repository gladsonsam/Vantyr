import type { ReactNode } from "react";
import { Radio } from "lucide-react";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { Spinner } from "@vantyr/ui/components/spinner";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import {
  AvailabilityGate,
  UnavailableSection,
} from "@/features/network/components/AvailabilityGate";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import { useNetworkRuntime } from "@/features/network/runtime/NetworkRuntimeSource";
import { useProxyAccessQuery, useProxyQuery } from "@/features/network/runtime/useRuntimeQueries";
import { KeyValueCard, KeyValueGrid } from "@/components/common/resource-detail/KeyValueCard";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { SignInCredentialsCard } from "./CredentialsCard";
import { SessionsCard } from "./SessionsCard";
import { InspectionCard } from "./InspectionCard";

/** Proxy sign-in credentials and sessions, or the standard unavailable state. */
function ProxyAccessSections() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const query = useProxyAccessQuery();
  if (query.isPending) return null;
  if (query.isError) {
    return (
      <LoadFailedCard message="Couldn’t load proxy sign-in." onRetry={() => void query.refetch()} />
    );
  }
  if (query.data.state === "unavailable") {
    return (
      <UnavailableSection
        title="Sign-in credentials"
        reason="Proxy sign-in isn’t available on this server yet."
      />
    );
  }
  const access = query.data.data;
  return (
    <>
      <SignInCredentialsCard household={household.id} access={access} isAdmin={isAdmin} />
      <SessionsCard household={household.id} access={access} isAdmin={isAdmin} />
    </>
  );
}

type ProxyData = Extract<
  Awaited<ReturnType<ReturnType<typeof useNetworkRuntime>["proxy"]>>,
  { state: "ready" }
>["data"];

/** Loads the proxy snapshot once for a page, or shows the standard loading, failed or unavailable state. */
function ProxyGate({ children }: { children: (proxy: ProxyData) => ReactNode }) {
  const query = useProxyQuery();
  if (query.isPending) {
    return (
      <div className="flex items-center justify-center gap-2 rounded-xl border border-border/70 bg-card/10 py-12 text-sm text-muted-foreground">
        <Spinner /> Loading…
      </div>
    );
  }
  if (query.isError) {
    return (
      <LoadFailedCard message="Couldn’t load the proxy." onRetry={() => void query.refetch()} />
    );
  }
  if (query.data.state === "unavailable") {
    return <UnavailableSection title="Proxy" reason={query.data.reason} />;
  }
  return <>{children(query.data.data)}</>;
}

/** Where the proxy listens. Read-only: the listener and its limits are set by the gateway operator. */
export function ProxyOverviewPage() {
  return (
    <ProxyGate>
      {(proxy) => (
        <div className="space-y-8">
          <SettingsPageHeader
            title="Overview"
            description="Where the proxy listens and what it accepts. This is read-only here."
          />
          <AvailabilityGate title="Listener" value={proxy.listener}>
            {(listener) => (
              <SettingsSection title="Listener" icon={<Radio />} variant="plain">
                <KeyValueGrid className="sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-3">
                  <KeyValueCard label="Address">{listener.address}</KeyValueCard>
                  <KeyValueCard label="Accepts" format="text">
                    {listener.protocols
                      .map((p) => (p === "connect" ? "CONNECT" : "HTTP"))
                      .join(" and ")}
                  </KeyValueCard>
                  <KeyValueCard label="Destinations" format="text">
                    {listener.destinationPolicy}
                  </KeyValueCard>
                </KeyValueGrid>
              </SettingsSection>
            )}
          </AvailabilityGate>
        </div>
      )}
    </ProxyGate>
  );
}

/** Sign-in credentials and who is signed in through the proxy. */
export function ProxySignInPage() {
  return <ProxyAccessSections />;
}

/** HTTPS inspection: an explicit opt-in, not "working" until devices report trusting the authority. */
export function ProxyInspectionPage() {
  return (
    <ProxyGate>
      {(proxy) => (
        <AvailabilityGate title="HTTPS inspection" value={proxy.inspection}>
          {(inspection) => <InspectionCard inspection={inspection} />}
        </AvailabilityGate>
      )}
    </ProxyGate>
  );
}
