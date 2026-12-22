import { useState, type FormEvent } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { networkQueries } from "@/api/queries/network";
import type { DnsDiagnosticResult } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { useRowKeys } from "@/hooks/useRowKeys";
import { Choice } from "./SettingRow";

const RECORD_TYPES = ["A", "AAAA", "CNAME", "TXT", "MX", "NS", "HTTPS"].map((type) => ({
  value: type,
  label: type,
}));

const TARGETS = [
  { value: "gateway", label: "Ask the gateway" },
  { value: "upstream", label: "Ask its DNS servers" },
] as const;

/** A real lookup on a gateway. The gateway answers when it next checks in, so the result is polled. */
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
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (gateway && name.trim()) request.mutate();
  };
  const problem = lookupProblem({
    gatewaysFailed: gateways.isError,
    noGateway: gateways.isSuccess && choices.length === 0,
    error: request.error ?? status.error,
    result: status.data,
  });
  return (
    <SettingsSection title="Test a lookup">
      <form className="flex flex-wrap gap-2 px-5 py-4" onSubmit={submit}>
        <Input
          aria-label="Name to look up"
          className="min-w-48 flex-1"
          value={name}
          disabled={busy}
          placeholder="example.com"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          onChange={(e) => setName(e.target.value)}
          maxLength={253}
        />
        <Choice
          label="Record type"
          className="w-24"
          disabled={busy}
          value={recordType}
          options={RECORD_TYPES}
          onChange={setRecordType}
        />
        <Choice
          label="Who to ask"
          className="w-48"
          disabled={busy}
          value={target}
          options={TARGETS}
          onChange={setTarget}
        />
        {choices.length > 1 ? (
          <Choice
            label="Gateway"
            className="w-44"
            disabled={busy}
            value={gateway}
            options={choices.map((g) => ({ value: g.id, label: g.label }))}
            onChange={setGateway}
          />
        ) : null}
        <Button type="submit" disabled={busy || !gateway || !name.trim()}>
          {busy ? <Spinner /> : null}
          Look up
        </Button>
      </form>
      {problem ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {problem}
        </p>
      ) : null}
      {status.data?.result ? <LookupResult result={status.data.result} /> : null}
    </SettingsSection>
  );
}

function lookupProblem({
  gatewaysFailed,
  noGateway,
  error,
  result,
}: {
  gatewaysFailed: boolean;
  noGateway: boolean;
  error: Error | null;
  result: DnsDiagnosticResult | undefined;
}): string | null {
  if (gatewaysFailed) return "Couldn’t load your DNS gateways. Reload the page to try again.";
  if (noGateway) return "Connect a DNS gateway first.";
  if (error) return errorText(error);
  if (result?.state === "expired") return "The gateway didn’t answer in time. Check that it is on.";
  return null;
}

function outcomeText({ outcome, response_code }: NonNullable<DnsDiagnosticResult["result"]>) {
  if (outcome === "timed_out") return "Timed out";
  if (outcome === "failed") return "Lookup failed";
  if (response_code === "NXDOMAIN") return "No such name";
  return !response_code || response_code === "NOERROR" ? "Answered" : response_code;
}

function LookupResult({ result }: { result: NonNullable<DnsDiagnosticResult["result"]> }) {
  const keys = useRowKeys(result.answers);
  const answered = result.outcome === "answered";
  return (
    <div role="status" className="grid gap-x-6 gap-y-2 px-5 py-4 text-sm sm:grid-cols-[11rem_1fr]">
      <p className="flex items-baseline gap-3">
        <span className={answered ? "font-medium" : "font-medium text-destructive"}>
          {outcomeText(result)}
        </span>
        {answered ? (
          <span className="text-muted-foreground tabular-nums">{result.elapsed_ms} ms</span>
        ) : null}
      </p>
      <ul className="min-w-0 space-y-1 break-words tabular-nums">
        {result.answers.map((answer, i) => (
          <li key={keys[i]}>{answer}</li>
        ))}
        {answered && result.answers.length === 0 ? (
          <li className="text-muted-foreground">No records</li>
        ) : null}
        {result.truncated ? <li className="text-muted-foreground">More answers cut off</li> : null}
      </ul>
    </div>
  );
}
