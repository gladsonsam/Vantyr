import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { useEffect, useRef, useState } from "react";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { errorText } from "@/api/client";
import { SectionCard } from "@/components/common/SectionCard";
import { PendingApprovalsCard } from "./PendingApprovalsCard";
import type { PendingAgentClaim } from "./PendingApprovalsCard";
import { EnrollmentTokenForm } from "./EnrollmentTokenForm";
import { PairingCodeList, type EnrollmentToken, type TokenUse } from "./PairingCodeList";
import { PairingCodeResult, type EnrollmentResult } from "./PairingCodeResult";
import type { EnrollmentTokenBody } from "./lib/enrollmentTokenForm";

interface AgentEnrollmentSettingsProps {
  isAdmin: boolean;
  enrollClaims: PendingAgentClaim[];
  enrollClaimsLoading: boolean;
  /** Why the waiting-for-approval check failed; without it an empty list means nothing is waiting. */
  enrollClaimsError?: string | null;
  onRefreshClaims: () => Promise<void>;
  onApproveClaim: (claim: PendingAgentClaim, agentName: string) => Promise<void>;
  onRejectClaim: (claim: PendingAgentClaim) => Promise<void>;

  enrollTokens: EnrollmentToken[];
  enrollTokensLoading: boolean;
  enrollTokensError: string | null;
  setEnrollTokensError: (err: string | null) => void;
  loadEnrollmentTokens: () => Promise<void>;

  onGenerateToken: (body: {
    uses: number;
    expires_in_hours?: number;
    note?: string;
  }) => Promise<{ enrollment_token: string; uses: number; expires_at: string | null }>;
  onRevokeToken: (id: string) => Promise<void>;
  onRevokeAllTokens: () => Promise<void>;
  onListTokenUses: (id: string) => Promise<TokenUse[]>;
}

export function AgentEnrollmentSettings({
  isAdmin,
  enrollClaims,
  enrollClaimsLoading,
  enrollClaimsError = null,
  onRefreshClaims,
  onApproveClaim,
  onRejectClaim,
  enrollTokens,
  enrollTokensLoading,
  enrollTokensError,
  setEnrollTokensError,
  loadEnrollmentTokens,
  onGenerateToken,
  onRevokeToken,
  onRevokeAllTokens,
  onListTokenUses,
}: AgentEnrollmentSettingsProps) {
  const [listedAt] = useState(() => Date.now());
  const [enrollError, setEnrollError] = useState<string | null>(null);
  const [enrollResult, setEnrollResult] = useState<EnrollmentResult | null>(null);

  const generateRequest = useRef(0);
  useEffect(
    () => () => {
      generateRequest.current += 1;
    },
    [],
  );
  const handleGenerate = async (body: EnrollmentTokenBody) => {
    const request = ++generateRequest.current;
    setEnrollError(null);
    try {
      const r = await onGenerateToken(body);
      if (generateRequest.current !== request) return;
      setEnrollResult({
        token: r.enrollment_token,
        uses: r.uses,
        expires_at: r.expires_at,
      });
      await loadEnrollmentTokens();
      await onRefreshClaims();
    } catch (e: unknown) {
      if (generateRequest.current !== request) return;
      setEnrollError(errorText(e));
      setEnrollResult(null);
    }
  };

  if (!isAdmin) return null;

  return (
    <>
      {enrollClaimsError ? (
        <ActionNotice
          title="Couldn’t check for devices waiting for approval"
          action={<RetryButton onClick={() => void onRefreshClaims()} />}
        >
          {enrollClaimsError}
        </ActionNotice>
      ) : null}
      <PendingApprovalsCard
        claims={enrollClaims}
        loading={enrollClaimsLoading}
        onRefresh={onRefreshClaims}
        onApprove={onApproveClaim}
        onReject={onRejectClaim}
      />

      <SectionCard
        title="New pairing code"
        help="Enter the code in the Vantyr app on the new device. Its password and modules can only be turned on there."
        bodyClassName="flex flex-col gap-4"
      >
        <EnrollmentTokenForm layout="card" onGenerate={handleGenerate} />
        {enrollError ? (
          <Alert variant="destructive">
            <AlertDescription>Couldn’t generate a code. {enrollError}</AlertDescription>
          </Alert>
        ) : null}
        {enrollResult ? <PairingCodeResult result={enrollResult} /> : null}
      </SectionCard>

      <PairingCodeList
        tokens={enrollTokens}
        loading={enrollTokensLoading}
        error={enrollTokensError}
        listedAt={listedAt}
        onRefresh={loadEnrollmentTokens}
        onRevoke={onRevokeToken}
        onRevokeAll={onRevokeAllTokens}
        onListUses={onListTokenUses}
        onClearError={() => setEnrollTokensError(null)}
      />
    </>
  );
}
