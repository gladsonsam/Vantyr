import { ShieldCheck } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import type { RouterCertificateReview } from "@/api/endpoints/routers";

export function ConsoleCertificate({
  review,
  address,
  busy,
  approve,
}: {
  review: RouterCertificateReview;
  address: string;
  busy: boolean;
  approve: () => void;
}) {
  const expiry = new Date(review.expires_at);
  return (
    <section
      aria-labelledby="console-certificate-title"
      className="space-y-4 border-t border-border/50 pt-4"
    >
      <h4 id="console-certificate-title" className="flex items-center gap-2 text-sm font-semibold">
        <ShieldCheck className="size-4" aria-hidden="true" />
        {review.usable ? "Trust this console?" : "This certificate can’t be used"}
      </h4>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-sm">
        <dt className="text-muted-foreground">Console</dt>
        <dd className="break-all">{address}</dd>
        <dt className="text-muted-foreground">Certificate</dt>
        <dd className="break-all">{new URL(review.base_url).hostname}</dd>
        <dt className="text-muted-foreground">Expires</dt>
        <dd>{Number.isFinite(expiry.getTime()) ? expiry.toLocaleDateString() : "Not recorded"}</dd>
      </dl>
      <details className="text-sm">
        <summary className="cursor-pointer text-muted-foreground">Fingerprint</summary>
        <p className="mt-2 break-all tabular-nums text-xs">{review.sha256}</p>
      </details>
      {review.usable ? (
        <Button type="button" disabled={busy} onClick={approve}>
          Trust and connect
        </Button>
      ) : (
        <p className="text-sm text-destructive">
          Install a valid certificate on the console, or add its file under More options.
        </p>
      )}
    </section>
  );
}
