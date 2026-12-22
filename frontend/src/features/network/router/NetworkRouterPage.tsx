import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { useNetworkHousehold } from "../access/networkScope";
import { useNetworkAdminQuery } from "../access/useNetworkAdmin";
import { ConnectRouter } from "./ConnectRouter";
import { RouterSettings } from "./RouterSettings";
import { Router } from "lucide-react";
import { api, errorText } from "@/api";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { PageLoading } from "../components/PageLoading";

function HomeRouters({ home }: { home: string }) {
  const queryClient = useQueryClient();
  const [selected, setSelected] = useState("");
  const query = useQuery({
    queryKey: ["network", home, "routers"],
    queryFn: () => api.networkRouters(home),
    retry: false,
  });
  if (query.isPending) return <PageLoading />;
  if (query.isError)
    return (
      <LoadFailedCard
        message="Couldn’t load the router"
        detail={errorText(query.error)}
        onRetry={() => void query.refetch()}
      />
    );
  const routers = query.data.connections ?? [];
  const router = routers.find((item) => item.id === selected) ?? routers[0];
  if (!router)
    return (
      <ConnectRouter
        home={home}
        connected={() => void queryClient.invalidateQueries({ queryKey: ["network", home] })}
      />
    );
  return (
    <div className="space-y-6">
      {routers.length > 1 ? (
        <SegmentToggle
          label="Router"
          className="w-fit"
          value={router.id}
          onChange={setSelected}
          options={routers.map((item) => ({ value: item.id, label: item.label }))}
        />
      ) : null}
      <RouterSettings key={router.id} home={home} router={router} />
    </div>
  );
}

function RouterContent({ home }: { home: string }) {
  const admin = useNetworkAdminQuery(home);
  if (admin.isPending) return <PageLoading />;
  if (admin.isSuccess) return <HomeRouters home={home} />;
  return (
    <EmptyState title="Ask a parent to set up the router" icon={<Router />} iconVariant="icon" />
  );
}

export function NetworkRouterPage() {
  const home = useNetworkHousehold();
  return (
    <div className="space-y-6">
      <SettingsPageHeader title="Router" />
      <RouterContent home={home.id} />
    </div>
  );
}
