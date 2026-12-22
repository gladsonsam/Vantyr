import { CopyTextButton } from "@/components/common/CopyTextButton";
import { fmtDateTime, fmtFromNow } from "@/lib/utils";
import { formatEnrollmentOtp6 } from "./formatEnrollmentCode";

export interface EnrollmentResult {
  token: string;
  uses: number;
  expires_at: string | null;
}

/** A code that was just made. The server never shows it again, so it is large and copyable. */
export function PairingCodeResult({ result }: { result: EnrollmentResult }) {
  return (
    <div role="status" className="flex flex-wrap items-center gap-x-6 gap-y-2">
      <span className="text-2xl font-bold tracking-widest select-all">
        {formatEnrollmentOtp6(result.token)}
      </span>
      <CopyTextButton text={result.token} label="Copy code" />
      <span className="flex flex-wrap gap-x-4 text-sm text-muted-foreground">
        <span>{result.uses === 1 ? "1 device" : `${result.uses} devices`}</span>
        {result.expires_at ? (
          <span title={fmtDateTime(result.expires_at)}>
            Expires {fmtFromNow(new Date(result.expires_at))}
          </span>
        ) : (
          <span>No expiry</span>
        )}
        <span className="text-warning">Shown only once</span>
      </span>
    </div>
  );
}
