import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@vantyr/ui/components/dialog";
import { api } from "@/api";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { enrollmentKeys, enrollmentQueries } from "@/api/queries/enrollment";
import { EnrollmentTokenForm } from "./EnrollmentTokenForm";
import type { EnrollmentTokenBody } from "./lib/enrollmentTokenForm";
import { PairingCodeResult, type EnrollmentResult } from "./PairingCodeResult";
import { PendingApprovalsCard, type PendingAgentClaim } from "./PendingApprovalsCard";

type AgentSetupHints = {
  mdns: "advertising" | "disabled_by_env" | "unavailable_no_wss_url";
  agent_wss_url: string | null;
  mdns_port: number;
};

interface AddAgentModalProps {
  visible: boolean;
  onDismiss: () => void;
}

const NO_CLAIMS: PendingAgentClaim[] = [];

/** `e.message`, falling back to the value itself. */
function messageOf(e: unknown): string | null {
  if (e == null) return null;
  return String((e as { message?: string })?.message ?? e);
}

/** Only when the device cannot find this server by itself: what an admin has to fix. */
function discoveryProblem(h: AgentSetupHints): string | null {
  if (h.mdns === "advertising") return null;
  if (h.mdns === "disabled_by_env")
    return "Discovery is off on this server, so paste the address on the device.";
  return "The server has no public address (PUBLIC_BASE_URL). Use the wss:// address you reach this dashboard on.";
}

export function AddAgentModal({ visible, onDismiss }: AddAgentModalProps) {
  const queryClient = useQueryClient();
  // Re-read on every open.
  const hintsQuery = useQuery({ ...enrollmentQueries.setupHints(), enabled: visible });
  const hints: AgentSetupHints | null = hintsQuery.isError ? null : (hintsQuery.data ?? null);
  const hintsErr = messageOf(hintsQuery.error);
  const hintsLoading = hintsQuery.isFetching;

  const [enrollError, setEnrollError] = useState<string | null>(null);
  const [enrollResult, setEnrollResult] = useState<EnrollmentResult | null>(null);
  // Pending approvals refresh every 5 s while the dialog is open (shared with the fleet page's card).
  const claimsQuery = useQuery({
    ...enrollmentQueries.claims(),
    enabled: visible,
    refetchInterval: 5000,
  });
  const claims: PendingAgentClaim[] = claimsQuery.data?.claims ?? NO_CLAIMS;
  const claimsLoading = claimsQuery.isFetching;
  const claimsError = messageOf(claimsQuery.error);

  const loadClaims = () => queryClient.invalidateQueries({ queryKey: enrollmentKeys.claims() });

  const [prevVisible, setPrevVisible] = useState(false);

  if (visible !== prevVisible) {
    setPrevVisible(visible);
    if (visible) {
      setEnrollResult(null);
      setEnrollError(null);
    }
  }

  const generateEnrollmentToken = async (body: EnrollmentTokenBody) => {
    setEnrollError(null);
    try {
      const r = await api.createAgentEnrollmentToken(body);
      setEnrollResult({
        token: r.enrollment_token,
        uses: r.uses,
        expires_at: r.expires_at,
      });
      await loadClaims();
    } catch (e: unknown) {
      setEnrollError(String((e as { message?: string })?.message ?? e));
      setEnrollResult(null);
    }
  };

  const problem = hints ? discoveryProblem(hints) : null;

  const approveClaim = async (claim: PendingAgentClaim, agentName: string) => {
    await api.approveAgentEnrollmentClaim(claim.id, { agent_name: agentName });
    await loadClaims();
  };

  const rejectClaim = async (claim: PendingAgentClaim) => {
    await api.rejectAgentEnrollmentClaim(claim.id);
    await loadClaims();
  };

  return (
    <Dialog open={visible} onOpenChange={(open) => !open && onDismiss()}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>Enroll agent</DialogTitle>
        </DialogHeader>
        <div className="grid gap-5">
          {hintsErr ? (
            <Alert variant="destructive">
              <AlertDescription>{hintsErr}</AlertDescription>
            </Alert>
          ) : null}
          {problem ? (
            <Alert variant="destructive">
              <AlertDescription>{problem}</AlertDescription>
            </Alert>
          ) : null}
          <DiscoveryInstructions hints={hints} hintsLoading={hintsLoading} />

          <EnrollmentTokenForm layout="dialog" onGenerate={generateEnrollmentToken} />
          {enrollError ? (
            <Alert variant="destructive">
              <AlertDescription>{enrollError}</AlertDescription>
            </Alert>
          ) : null}
          {enrollResult ? <PairingCodeResult result={enrollResult} /> : null}
          <PendingApprovalsCard
            claims={claims}
            loading={claimsLoading}
            onRefresh={loadClaims}
            onApprove={approveClaim}
            onReject={rejectClaim}
          />
          {claimsError ? (
            <Alert variant="destructive">
              <AlertDescription>{claimsError}</AlertDescription>
            </Alert>
          ) : null}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function DiscoveryInstructions({
  hints,
  hintsLoading,
}: {
  hints: AgentSetupHints | null;
  hintsLoading: boolean;
}) {
  return (
    <ol className="grid list-decimal gap-2.5 pl-5 text-sm marker:text-muted-foreground">
      <li>
        On the device, open Vantyr settings{" "}
        <kbd className="rounded bg-muted px-1.5 py-0.5 font-sans text-xs">Ctrl+Shift+F12</kbd>
      </li>
      <li>
        {hints?.mdns === "advertising"
          ? "Choose Discover server, or paste this address"
          : "Paste this server address"}
        {hintsLoading && !hints ? (
          <span className="mt-1.5 block text-muted-foreground">Loading…</span>
        ) : hints?.agent_wss_url ? (
          <span className="mt-1.5 flex items-center gap-2">
            <span className="min-w-0 break-all select-all">{hints.agent_wss_url}</span>
            <CopyTextButton text={hints.agent_wss_url} label="Copy" />
          </span>
        ) : null}
      </li>
      <li>Generate a code, enter it on the device, then approve the device here</li>
    </ol>
  );
}
