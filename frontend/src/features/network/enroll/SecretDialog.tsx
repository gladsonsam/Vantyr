import type { NetworkSetupGrantIssued } from "@/api/types";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { Spinner } from "@vantyr/ui/components/spinner";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { enrollErrorText, formatCountdown, useSecondsLeft } from "./enrollLib";

function CodeRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="space-y-1.5">
      <div className="text-sm font-medium">{label}</div>
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1 rounded-md bg-muted px-3 py-2 text-sm break-all select-all">
          {value}
        </div>
        <CopyTextButton text={value} />
      </div>
    </div>
  );
}

/**
 * The setup code and its password, shown exactly once. It closes only through an explicit button, and the
 * parent drops it from state on close.
 */
export function SecretDialog({
  issued,
  deviceLabel,
  verifying,
  verifyError,
  onVerify,
  onClose,
}: {
  issued: NetworkSetupGrantIssued | null;
  deviceLabel: string;
  verifying: boolean;
  verifyError: unknown;
  onVerify: () => void;
  onClose: () => void;
}) {
  const left = useSecondsLeft(issued?.expires_at ?? null);
  return (
    <Dialog open={issued !== null} onOpenChange={() => undefined}>
      <DialogContent showCloseButton={false} className="sm:max-w-lg">
        {issued ? (
          <>
            <DialogHeader>
              <DialogTitle>Sign in {deviceLabel}</DialogTitle>
              <DialogDescription className={left > 0 ? "text-warning" : "text-destructive"}>
                {left > 0
                  ? `Shown only once. It stops working in ${formatCountdown(left)}.`
                  : "This code has expired. Close it and get a new one."}
              </DialogDescription>
            </DialogHeader>
            <CodeRow label="Code" value={issued.grant_id} />
            <CodeRow label="Password" value={issued.secret} />
            {verifyError ? (
              <p role="alert" className="text-sm text-destructive">
                {enrollErrorText(verifyError)}
              </p>
            ) : null}
            <DialogFooter>
              <Button variant="outline" onClick={onClose}>
                Close
              </Button>
              <Button disabled={verifying || left === 0} onClick={onVerify}>
                {verifying ? <Spinner /> : null} Sign in now
              </Button>
            </DialogFooter>
          </>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
