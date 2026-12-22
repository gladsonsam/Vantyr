import { PlugZap, RotateCw } from "lucide-react";
import { useEffect, useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, errorText, isApiError } from "@/api";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

export function LocalDnsSetup({
  household,
  advanced = false,
}: {
  household: string;
  advanced?: boolean;
}) {
  const client = useQueryClient();
  const query = useQuery({
    queryKey: ["network", household, "local-setup"],
    queryFn: () => api.networkLocalSetup(household),
    retry: false,
  });
  const connect = useMutation({
    mutationFn: () => api.networkConnectLocalDns(household),
    onSuccess: () => client.invalidateQueries({ queryKey: ["network"] }),
  });
  const state = query.data?.state;
  const attemptedHome = useRef<string | null>(null);
  const connectDns = connect.mutate;
  useEffect(() => {
    // The operator selected this bundled service; finish its initial internal
    // setup through the real signed-in parent's scoped API. Revoked/broken
    // credentials require the explicit reconnect action instead.
    if (!advanced && state === "needs_setup" && attemptedHome.current !== household) {
      attemptedHome.current = household;
      connectDns();
    }
  }, [advanced, state, household, connectDns]);
  if (query.isError && !advanced && !(isApiError(query.error) && query.error.status === 404)) {
    return (
      <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
        Check DNS setup again
      </Button>
    );
  }
  if (!state || state === "unavailable" || state === "needs_adoption") return null;
  if (advanced !== (state === "ready")) return null;
  const reconnect = state === "ready" || state === "needs_repair";
  const Icon = reconnect ? RotateCw : PlugZap;
  return (
    <div className="flex flex-wrap items-center justify-end gap-x-3 gap-y-1">
      {connect.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(connect.error)}
        </p>
      ) : null}
      <Button
        variant="outline"
        size="sm"
        disabled={connect.isPending}
        onClick={() => connect.mutate()}
      >
        {connect.isPending ? <Spinner /> : <Icon className="size-4" aria-hidden="true" />}
        {connect.isPending ? "Connecting…" : reconnect ? "Reconnect DNS" : "Finish DNS setup"}
      </Button>
    </div>
  );
}
