import type { ReactNode } from "react";
import { Navigate } from "react-router-dom";
import { CopyValue } from "@/components/common/CopyValue";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard } from "@/components/common/SectionCard";
import {
  AvailabilityGate,
  UnavailableSection,
} from "@/features/network/components/AvailabilityGate";
import { PageLoading } from "@/features/network/components/PageLoading";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { useNetworkAdmin } from "@/features/network/access/useNetworkAdmin";
import type { ProxyView } from "@/features/network/runtime/types";
import { useProxyAccessQuery, useProxyQuery } from "@/features/network/runtime/useRuntimeQueries";
import { SignInCredentialsCard } from "./CredentialsCard";
import { InspectionCard } from "./InspectionCard";
import { SessionsCard } from "./SessionsCard";

/** The address to enter on a device. Read-only: whoever runs the gateway chooses it. */
function ProxyAddress() {
  const query = useProxyQuery();
  if (query.isPending) return null;
  if (query.isError) {
    return (
      <LoadFailedCard
        message="Couldn’t load the proxy address"
        onRetry={() => void query.refetch()}
      />
    );
  }
  const listener = query.data.state === "ready" ? query.data.data.listener : null;
  if (listener?.state !== "ready") return null;
  return (
    <SectionCard label="Proxy address">
      <dl className="flex flex-wrap items-center justify-between gap-x-6 gap-y-1 text-sm">
        <dt>Proxy address</dt>
        <dd title={listener.data.destinationPolicy}>
          <CopyValue text={listener.data.address} label="proxy address" />
        </dd>
      </dl>
    </SectionCard>
  );
}

function ProxyAccessSections() {
  const household = useNetworkHousehold();
  const isAdmin = useNetworkAdmin(household.id);
  const query = useProxyAccessQuery();
  if (query.isPending) return <PageLoading />;
  if (query.isError) {
    return (
      <LoadFailedCard message="Couldn’t load the sign-ins" onRetry={() => void query.refetch()} />
    );
  }
  if (query.data.state === "unavailable") {
    return (
      <UnavailableSection title="Sign-ins" reason="Proxy sign-in isn’t available on this server." />
    );
  }
  const access = query.data.data;
  return (
    <>
      <SessionsCard household={household.id} access={access} isAdmin={isAdmin} />
      <SignInCredentialsCard household={household.id} access={access} isAdmin={isAdmin} />
    </>
  );
}

/** How people sign in to the proxy, and who is signed in now. */
export function ProxySignInPage() {
  return (
    <div className="space-y-6">
      <ProxyAddress />
      <ProxyAccessSections />
    </div>
  );
}

/** `/network/proxy/listener` only held the address, which is needed where people sign in. */
export function ProxyOverviewPage() {
  return <Navigate to="/network/proxy/sign-in" replace />;
}

/** Loads the proxy snapshot once for a page, or shows the standard loading, failed or unavailable state. */
function ProxyGate({ children }: { children: (proxy: ProxyView) => ReactNode }) {
  const query = useProxyQuery();
  if (query.isPending) return <PageLoading />;
  if (query.isError) {
    return (
      <LoadFailedCard
        message="Couldn’t load HTTPS inspection"
        onRetry={() => void query.refetch()}
      />
    );
  }
  if (query.data.state === "unavailable") {
    return <UnavailableSection title="HTTPS inspection" reason={query.data.reason} />;
  }
  return <>{children(query.data.data)}</>;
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
