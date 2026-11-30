import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { useNetworkHousehold } from "../access/networkScope";
import { useNetworkAdminQuery } from "../access/useNetworkAdmin";
import { ConnectRouter } from "./ConnectRouter";
import { RouterSettings } from "./RouterSettings";
import { api } from "@/api";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

const selectClass =
  "h-10 w-full rounded-md border border-input bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring";
function HomeRouters({ home }: { home: string }) {
  const queryClient = useQueryClient();
  const [selected, setSelected] = useState("");
  const query = useQuery({
    queryKey: ["network", home, "routers"],
    queryFn: () => api.networkRouters(home),
    retry: false,
  });
  if (query.isPending) return <Spinner />;
  if (query.isError)
    return (
      <div role="alert" className="space-y-3">
        <p className="text-sm">Router setup is unavailable.</p>
        <Button variant="outline" onClick={() => void query.refetch()}>
          Retry
        </Button>
      </div>
    );
  const routers = query.data.connections ?? [];
  const router = routers.find((item) => item.id === selected) ?? routers[0];
  return router ? (
    <div className="space-y-6">
      {routers.length > 1 ? (
        <select
          aria-label="Router"
          className={selectClass}
          value={router.id}
          onChange={(event) => setSelected(event.target.value)}
        >
          {routers.map((item) => (
            <option key={item.id} value={item.id}>
              {item.label}
            </option>
          ))}
        </select>
      ) : null}
      <RouterSettings key={router.id} home={home} router={router} />
    </div>
  ) : (
    <ConnectRouter
      home={home}
      connected={() => void queryClient.invalidateQueries({ queryKey: ["network", home] })}
    />
  );
}

export function NetworkRouterPage() {
  const home = useNetworkHousehold();
  const admin = useNetworkAdminQuery(home.id);
  return (
    <div className="space-y-6">
      <SettingsPageHeader title="Router" />
      {admin.isPending ? (
        <Spinner />
      ) : admin.isSuccess ? (
        <HomeRouters home={home.id} />
      ) : (
        <p className="text-sm text-muted-foreground">
          Router setup requires a parent with home access.
        </p>
      )}
    </div>
  );
}
