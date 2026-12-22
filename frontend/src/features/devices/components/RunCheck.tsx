import { Loader2, RotateCw } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { useNetworkRuntime } from "@/features/network/runtime/NetworkRuntimeSource";
import { useRunCheckMutation } from "@/features/network/runtime/useRuntimeQueries";
import { cn } from "@/lib/utils";

const NAME = { dns: "Check DNS now", proxy: "Check the proxy now" } as const;

/** Asks the gateway whether it can see this device right now, and says what it answered. */
export function RunCheck({ deviceId, kind }: { deviceId: string; kind: "dns" | "proxy" }) {
  const runtime = useNetworkRuntime();
  const check = useRunCheckMutation();
  if (!runtime.canRunCheck) return null;
  const result = check.data?.state === "ready" ? check.data.data : null;
  const failed = check.isError || (check.isSuccess && result?.ok !== true);
  return (
    <span className="flex min-w-0 items-center gap-2">
      <span role="status" className="min-w-0 truncate text-sm">
        {check.isPending || check.isIdle ? null : (
          <span className={failed ? "text-destructive" : "text-success"}>
            {result?.detail ?? "Check failed"}
          </span>
        )}
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={NAME[kind]}
        title={NAME[kind]}
        disabled={check.isPending}
        onClick={() => check.mutate({ deviceId, kind })}
      >
        {check.isPending ? (
          <Loader2 className="animate-spin" />
        ) : (
          <RotateCw className={cn(failed && "text-destructive")} />
        )}
      </Button>
    </span>
  );
}
