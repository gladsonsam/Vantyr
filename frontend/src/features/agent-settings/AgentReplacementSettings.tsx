import { useState } from "react";
import { api } from "@/api";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Spinner } from "@vantyr/ui/components/spinner";
import { PairingCodeResult, type EnrollmentResult } from "@/features/enrollment/PairingCodeResult";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";

/** One row: a one-use pairing code tied to this device, for a reinstall or a new machine. */
export function AgentReplacementSettings({
  agentId,
  agentName,
}: {
  agentId: string;
  agentName: string;
}) {
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [code, setCode] = useState<EnrollmentResult | null>(null);

  const replace = async () => {
    setBusy(true);
    setError(null);
    setCode(null);
    try {
      const body = { uses: 1, bound_agent_id: agentId };
      const result = await api.createAgentEnrollmentToken(body);
      const boundId = result.bound_agent_id;
      if (boundId !== agentId) {
        await api.revokeAgentEnrollmentToken(result.id);
        throw new Error(
          "The server does not support device replacement yet. Update the server before re-enrolling.",
        );
      }
      setCode({ token: result.enrollment_token, uses: 1, expires_at: result.expires_at });
      setConfirm(false);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <SettingsRow
        label="Move to a new install"
        layout="switch"
        help="Disconnects this install and gives a code for the new one, which keeps the history and settings."
      >
        <Button
          variant="outline"
          size="sm"
          onClick={() => {
            setError(null);
            setConfirm(true);
          }}
          disabled={busy}
        >
          Get code
        </Button>
      </SettingsRow>
      {code && (
        <div className="px-5 py-4">
          <PairingCodeResult result={code} />
        </div>
      )}
      <Dialog
        open={confirm}
        onOpenChange={(open) => {
          if (!open && !busy) setConfirm(false);
        }}
      >
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Disconnect {agentName} and create a code?</DialogTitle>
          </DialogHeader>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <DialogFooter>
            <Button variant="outline" disabled={busy} onClick={() => setConfirm(false)}>
              Cancel
            </Button>
            <Button variant="destructive" disabled={busy} onClick={() => void replace()}>
              {busy && <Spinner />} Disconnect
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
