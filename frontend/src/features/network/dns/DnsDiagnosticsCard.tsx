import { useRowKeys } from "@/hooks/useRowKeys";
import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Search } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { networkQueries } from "@/api/queries/network";
import { SettingsSection } from "@/features/network/components/SettingsSection";
const selectClass = "h-9 rounded-md border border-input bg-background px-3 text-sm";
export function DnsDiagnosticsCard({ householdId }: { householdId: string }) {
  const queryClient = useQueryClient();
  const [name, setName] = useState("");
  const [recordType, setRecordType] = useState("A");
  const [target, setTarget] = useState<"gateway" | "upstream">("gateway");
  const [selectedGateway, setGateway] = useState("");
  const [probeId, setProbeId] = useState<string | null>(null);
  const gateways = useQuery(networkQueries.gateways(householdId, "dns"));
  const choices = gateways.data?.gateways.filter((g) => g.enabled && !g.revoked_at) ?? [];
  const gateway = choices.find((g) => g.id === selectedGateway)?.id ?? choices[0]?.id ?? "";
  const status = useQuery({
    queryKey: ["network", householdId, "dns-diagnostic", probeId],
    queryFn: () => api.dnsDiagnostic(householdId, probeId!),
    enabled: probeId !== null,
    retry: false,
    refetchInterval: (query) => (query.state.data?.state === "pending" ? 1500 : false),
  });
  const request = useMutation({
    mutationFn: () =>
      api.dnsDiagnosticCreate(householdId, {
        gateway_id: gateway,
        name,
        record_type: recordType,
        target,
      }),
    onSuccess: (result) => {
      queryClient.setQueryData(["network", householdId, "dns-diagnostic", result.id], result);
      setProbeId(result.id);
    },
    onMutate: () => setProbeId(null),
  });
  const busy = request.isPending || status.data?.state === "pending";
  const result = status.data?.result;
  const answerKeys = useRowKeys(result?.answers ?? []);
  return (
    <SettingsSection
      title="Check DNS"
      icon={<Search />}
      help="Run a real lookup on the selected gateway. Gateway checks use its local test client, so access rules and filtering still apply. Upstream checks test the configured default servers directly."
    >
      <form
        className="space-y-4 px-5 py-4"
        onSubmit={(event) => {
          event.preventDefault();
          if (gateway && name.trim()) request.mutate();
        }}
      >
        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
          <label className="space-y-1 text-sm">
            Gateway
            <select
              className={`${selectClass} w-full`}
              disabled={busy || gateways.isPending}
              value={gateway}
              onChange={(e) => setGateway(e.target.value)}
            >
              {choices.length === 0 ? (
                <option value="">No DNS gateway available</option>
              ) : (
                choices.map((g) => (
                  <option key={g.id} value={g.id}>
                    {g.label}
                  </option>
                ))
              )}
            </select>
          </label>
          <label className="space-y-1 text-sm">
            Name
            <Input
              value={name}
              disabled={busy}
              placeholder="example.com"
              onChange={(e) => setName(e.target.value)}
              required
              maxLength={253}
            />
          </label>
          <label className="space-y-1 text-sm">
            Record type
            <select
              className={`${selectClass} w-full`}
              disabled={busy}
              value={recordType}
              onChange={(e) => setRecordType(e.target.value)}
            >
              {["A", "AAAA", "CNAME", "TXT", "MX", "NS", "HTTPS"].map((type) => (
                <option key={type}>{type}</option>
              ))}
            </select>
          </label>
          <label className="space-y-1 text-sm">
            Check
            <select
              className={`${selectClass} w-full`}
              disabled={busy}
              value={target}
              onChange={(e) => setTarget(e.target.value as "gateway" | "upstream")}
            >
              <option value="gateway">Gateway lookup</option>
              <option value="upstream">Upstream connection</option>
            </select>
          </label>
        </div>
        <DiagnosticActions busy={busy} gateway={gateway} name={name} status={status} />
        {gateways.isError ? (
          <p role="alert" className="text-sm text-destructive">
            Couldn’t load DNS gateways. Try reloading this page.
          </p>
        ) : null}
        {request.error || status.error ? (
          <p role="alert" className="text-sm text-destructive">
            {errorText(request.error ?? status.error)}
          </p>
        ) : null}
        {status.data?.state === "expired" ? (
          <p role="alert" className="text-sm text-warning">
            The gateway did not return a result in time. Check that it is online and up to date.
          </p>
        ) : null}
        {result ? (
          <DiagnosticResult result={result} answerKeys={answerKeys} status={status} />
        ) : null}
      </form>
    </SettingsSection>
  );
}

function DiagnosticResult({
  result,
  answerKeys,
  status,
}: {
  result: {
    id: string;
    outcome: "answered" | "timed_out" | "failed";
    response_code: string | null;
    answers: string[];
    elapsed_ms: number;
    bundle_generation: number | null;
    truncated: boolean;
  };
  answerKeys: readonly string[];
  status: import("@tanstack/react-query").UseQueryResult<
    import("../../../api/types").DnsDiagnosticResult,
    Error
  >;
}) {
  return (
    <div role="status" className="space-y-2 rounded-lg border border-border p-4 text-sm">
      <p className="font-medium">
        {result.outcome === "answered"
          ? `${result.response_code ?? "Response"} in ${result.elapsed_ms} ms`
          : result.outcome === "timed_out"
            ? "The DNS lookup timed out."
            : "The gateway could not complete this DNS check."}
      </p>
      {result.answers.length ? (
        <ul className="space-y-1 break-all tabular-nums text-xs">
          {result.answers.map((answer, i) => (
            <li key={answerKeys[i]}>{answer}</li>
          ))}
        </ul>
      ) : result.outcome === "answered" ? (
        <p className="text-muted-foreground">No answer records were returned.</p>
      ) : null}
      {result.truncated ? (
        <p className="text-xs text-muted-foreground">
          The response was shortened. Use a DNS client for the complete result.
        </p>
      ) : null}
      <p className="text-xs text-muted-foreground">
        Reported by the gateway for {status.data?.name}. This does not test a particular device’s
        network connection.
      </p>
    </div>
  );
}

function DiagnosticActions({
  busy,
  gateway,
  name,
  status,
}: {
  busy: boolean;
  gateway: string;
  name: string;
  status: import("@tanstack/react-query").UseQueryResult<
    import("../../../api/types").DnsDiagnosticResult,
    Error
  >;
}) {
  return (
    <div className="flex flex-wrap items-center gap-3">
      <Button type="submit" disabled={busy || !gateway || !name.trim()}>
        {busy ? <Spinner /> : null}
        {busy ? "Checking…" : "Run check"}
      </Button>
      {status.data?.state === "pending" ? (
        <p role="status" className="text-sm text-muted-foreground">
          Waiting for the gateway. Checks expire after one minute.
        </p>
      ) : null}
    </div>
  );
}
